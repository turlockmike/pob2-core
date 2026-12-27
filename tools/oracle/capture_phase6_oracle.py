#!/usr/bin/env python3
"""capture_phase6_oracle.py — capture Phase 6 oracle ground truth (17-digit): CAP-09 Node Power candidates, what-if overlays, nodepower / path power and anoint / support / config sweeps for moonlaif and the Phase 6 adversarial builds.

USAGE
  tools/oracle/capture_phase6_oracle.py              capture both snapshots (generates missing XML fixtures)
  tools/oracle/capture_phase6_oracle.py --regen      rebuild every Phase 6 XML fixture (p6_01..p6_04) first
  tools/oracle/capture_phase6_oracle.py --only moonlaif|adversarial
  tools/oracle/capture_phase6_oracle.py --check      re-capture live and require the stored snapshots to be reproduced
                                                     byte-for-byte (content minus capture_time/timing/diagnostics);
                                                     iterative EHP floats (TotalEHP / defence) may differ by
                                                     rel_err <= 1e-12 (upstream CalcDefence pairs() order), all else bitwise
  tools/oracle/capture_phase6_oracle.py --selftest   offline unit checks of the capture helpers (no oracle)

Drives tools/oracle/lua/phase6_server.lua (pob2core.phase6_probe over PoB2's own override calculator,
calcsTab:GetMiscCalculator, at the pinned fork commit, 17-digit floats). Work is split into *units*: one unit = a fresh
`load`, a `setup` (main socket group + Full DPS membership) and a list of ops (candidates, whatif_batch, nodepower,
path_power, anoint_sweep, support_sweep, config_sweep, errors, invariants). The Lua process is restarted every
RESTART_EVERY units so upstream PoB2's per-build Lua memory growth never reaches the earlyoom threshold.
Outputs:
  fixtures/snapshots/moonlaif.phase6.oracle.json      moonlaif: group 4 (Full DPS {4}), group 8 ({8}), group 4 ({4, 8})
  fixtures/adversarial/phase6_adversarial.oracle.json the 4 unseen Phase 6 adversarial builds (p6_01..p6_04)
  fixtures/adversarial/<id>.xml / .construct.json     XML built from phase6_adversarial.recipes.json
`content_sha256` excludes capture_time/timing. Exit: 0 ok, 1 drift (--check) or validation failure, 2 oracle/setup error.
"""
import argparse
import json
import math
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
import capture_phase4_oracle as C4  # noqa: E402
import capture_phase5_oracle as C5  # noqa: E402
import pob2core  # noqa: E402
from pob2core import EngineError  # noqa: E402
from pob2core import snapshot as S  # noqa: E402

SCHEMA = "pob2-oracle-phase6/1"
RECIPE_SCHEMA = "pob2-phase6-recipes/1"
PHASE = 6
SERVER = os.path.join(pob2core.LUA_DIR, "phase6_server.lua")
PROBE_LUA = os.path.join(pob2core.LUA_DIR, "pob2core", "phase6_probe.lua")
PROBE4_LUA = C4.PROBE_LUA
PROBE2_LUA = C4.PROBE2_LUA
PROBE1_LUA = C4.PROBE1_LUA
MOON_INPUT = "fixtures/moonlaif.char.json"
MOON_SNAP = "fixtures/snapshots/moonlaif.phase6.oracle.json"
ADV_DIR = "fixtures/adversarial"
ADV_RECIPES = f"{ADV_DIR}/phase6_adversarial.recipes.json"
ADV_SNAP = f"{ADV_DIR}/phase6_adversarial.oracle.json"
RESTART_EVERY = 2
PAIR = "offence/defence"
# CAP-09 §7.1/§7.2 moonlaif anchors (group 4, Full DPS {4}): reachable unallocated candidates, effect keys, cache keys.
# A sweep that silently lost most of the tree must not become the reference.
MIN_CANDIDATES = 3000
# Upstream CalcDefence.lua sums with pairs(), whose order follows LuaJIT's per-process hash seed, so iterative EHP floats
# may differ by 1 ULP between captures. --check tolerates exactly that on EHP-derived leaves; all else stays bitwise.
EHP_REL_TOL = 1e-12
EHP_MARKERS = (".TotalEHP.", ".defence.", ".defencePerPoint.")
EHP_TOP_N = 5
rel = C1.rel
core = C1.core

# moonlaif units (integer group refs). Group 4 = Infernal Legion spectre group, group 8 = second IL group.
MOON_UNITS = [
    {"id": "g4_whatif", "setup": {"main": 4, "fulldps": [4]}, "ops": [
        {"op": "candidates", "id": "candidates", "allocated": False, "rows": True},
        {"op": "candidates", "id": "candidates_alloc", "allocated": True, "rows": "alloc"},
        {"op": "whatif_batch", "id": "whatif_unalloc", "select": {"alloc": False, "n": 40}},
        {"op": "whatif_batch", "id": "whatif_alloc", "select": {"alloc": True, "n": 5}},
        {"op": "nodepower", "id": "np_d2_alldps", "stats": ["AllDPS"], "max_depth": 2},
        {"op": "nodepower", "id": "np_d2_pair", "max_depth": 2}]},
    {"id": "g4_full", "setup": {"main": 4, "fulldps": [4]}, "ops": [
        {"op": "nodepower", "id": "np_full", "stats": ["AllDPS", "IL", PAIR], "verify_keys": 20}]},
    {"id": "g4_sweeps", "setup": {"main": 4, "fulldps": [4]}, "ops": [
        {"op": "path_power", "id": "path_power", "stats": ["AllDPS", "IL", PAIR],
         "select": [{"alloc": False, "dmin": 2, "dmax": 5, "asc": False, "n": 20},
                    {"alloc": True, "depends_min": 2, "n": 10}]},
        {"op": "anoint_sweep", "id": "anoint_sweep", "sample": 20,
         "stats": ["AllDPS", "IL", "FullDPS", "Life", "EnergyShield", "TotalEHP", "Spirit", "Mana"]},
        {"op": "anoint_sweep", "id": "anoint_current", "ids": [14761],
         "stats": ["AllDPS", "IL", "FullDPS", "Life", "EnergyShield", "TotalEHP", "Spirit", "Mana"]},
        {"op": "config_sweep", "id": "config_sweep", "stats": ["AllDPS", "IL", "FullDPS", "TotalEHP"]},
        {"op": "support_sweep", "id": "support_sweep", "group": 4, "stats": ["AllDPS", "IL", "FullDPS"]},
        {"op": "errors", "id": "errors"},
        {"op": "invariants", "id": "invariants"}]},
    {"id": "g8", "setup": {"main": 8, "fulldps": [8]}, "ops": [
        {"op": "nodepower", "id": "np_d2_alldps", "stats": ["AllDPS"], "max_depth": 2},
        {"op": "nodepower", "id": "np_full_il", "stats": ["IL"]}]},
    {"id": "g4_fd48", "setup": {"main": 4, "fulldps": [4, 8]}, "ops": [
        {"op": "nodepower", "id": "np_d2_fulldps", "stats": ["FullDPS"], "max_depth": 2},
        {"op": "whatif_batch", "id": "whatif_top", "stats": ["FullDPS", "IL", "AllDPS", "CombinedDPS"],
         "top": {"of": "np_d2_fulldps", "stat": "FullDPS", "n": 8}},
        {"op": "invariants", "id": "invariants"}]},
]


class Phase6Oracle(C1.Phase1Oracle):
    """One warm phase6_server.lua process (17-digit floats); call/log/close come from the Phase 1 client."""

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


# @spec CAP-12#4, CAP-12#11
def new_pool():
    return C4.Pool(RESTART_EVERY, factory=Phase6Oracle)


# @spec CAP-12#4, CAP-12#5
def header(kind, pins):
    commit = S.fork_commit()
    lua = pob2core.LUA_DIR
    return {
        "schema": SCHEMA, "kind": kind, "phase": PHASE, "precision": S.PRECISION,
        "fork_commit": commit, "oracle_commit": commit, "pack_hash": None,
        "oracle": {
            "engine": "pob2core-v0 + phase1_probe + phase2_probe + phase4_probe + phase6_probe", "version": pins["version"],
            "probe_version": pins["probe_version"], "phase2_probe_version": pins["phase2_probe_version"],
            "phase1_probe_version": pins["phase1_probe_version"], "luajit": S._luajit_version(), "float_digits": 17,
            "phase6_server_lua_sha256": S.sha256_file(SERVER), "phase6_probe_lua_sha256": S.sha256_file(PROBE_LUA),
            "phase4_probe_lua_sha256": S.sha256_file(PROBE4_LUA), "phase2_probe_lua_sha256": S.sha256_file(PROBE2_LUA),
            "phase1_probe_lua_sha256": S.sha256_file(PROBE1_LUA),
            "init_lua_sha256": S.sha256_file(os.path.join(lua, "pob2core", "init.lua")),
            "corrections": S.correction_ids(), "corrections_lua_sha256": S.sha256_file(S.CORRECTIONS_LUA),
            "restart_every_units": RESTART_EVERY,
        },
    }


# ---------------------------------------------------------------- recipes / selection
# @spec CAP-12#6.1
def load_recipes(path=ADV_RECIPES):
    d = json.load(open(rel(path)))
    if d.get("schema") != RECIPE_SCHEMA:
        raise ValueError(f"{path}: recipes schema {d.get('schema')!r} != {RECIPE_SCHEMA!r}")
    ids = [b["id"] for b in d["builds"]]
    if len(set(ids)) != len(ids):
        raise ValueError(f"{path}: duplicate recipe ids")
    for b in d["builds"]:
        uids = [u["id"] for u in b["evaluate"]]
        if not uids or len(set(uids)) != len(uids):
            raise ValueError(f"{path}: {b['id']}: evaluate units missing or duplicated")
        for u in b["evaluate"]:
            oids = [o["id"] for o in u["ops"]]
            if len(set(oids)) != len(oids):
                raise ValueError(f"{path}: {b['id']}/{u['id']}: duplicate op ids")
    return d


# Evenly spaced pick of n items from an ordered list (deterministic, includes the first item).
# @spec CAP-09#8, CAP-12#6.3
def spaced(items, n):
    if n >= len(items):
        return list(items)
    return [items[(k * len(items)) // n] for k in range(n)]


# Candidate rows (id ASC) matching one selector: alloc, dist range, ascendancy, dependents count.
# @spec CAP-09#7.1, CAP-09#7.4, CAP-12#6.3
def select_rows(rows, sel):
    out = []
    for r in rows:
        if "alloc" in sel and r["alloc"] != sel["alloc"]:
            continue
        if "dmin" in sel and r["dist"] < sel["dmin"]:
            continue
        if "dmax" in sel and r["dist"] > sel["dmax"]:
            continue
        if sel.get("asc") is False and r["asc"] is not None:
            continue
        if "depends_min" in sel and r["depends_len"] < sel["depends_min"]:
            continue
        if "depends_max" in sel and r["depends_len"] > sel["depends_max"]:
            continue
        out.append(r)
    return spaced(out, sel["n"])


# whatif items for a list of candidate rows: add_nodes for unallocated, remove_nodes for allocated.
# @spec CAP-09#4, CAP-09#7.3
def node_items(rows):
    return [{"id": str(r["id"]), "edits": [{"op": "remove_nodes" if r["alloc"] else "add_nodes", "ids": [r["id"]]}]}
            for r in rows]


# Resolve socket-group labels inside edits (add_support / set_gem / set_main group refs).
# @spec CAP-12#6.1, CAP-12#6.3
def resolve_edits(labels, edits):
    out = []
    for e in edits:
        e = dict(e)
        if "group" in e:
            e["group"] = C5.resolve(labels, e["group"])
        out.append(e)
    return out


# Deliberately invalid requests: every CAP-09 §11 diagnostic code the probe raises, captured as {code, message}.
# @spec CAP-09#11, CAP-09#10
def error_cases(cands):
    unalloc = next((r["id"] for r in cands if not r["alloc"]), None)
    # Small (Normal) passives never carry an Instill recipe; notables usually do (moonlaif's first is Insightfulness).
    alloc_plain = next((r["id"] for r in cands if r["alloc"] and r.get("type") == "Normal"), None)
    return [
        ("unknown_stat", "nodepower", {"stats": ["NoSuchStat"], "max_depth": 1}),
        ("stat_needs_fulldps", "whatif", {"edits": [], "stats": ["FullDPS"], "fulldps": False}),
        ("unknown_node", "whatif", {"edits": [{"op": "add_nodes", "ids": [999999999]}], "stats": ["AllDPS"]}),
        ("remove_unallocated", "whatif", {"edits": [{"op": "remove_nodes", "ids": [unalloc]}], "stats": ["AllDPS"]}),
        ("grant_no_recipe", "whatif", {"edits": [{"op": "grant_passive", "node": alloc_plain}], "stats": ["AllDPS"]}),
        ("unknown_edit_op", "whatif", {"edits": [{"op": "frobnicate"}], "stats": ["AllDPS"]}),
        ("two_replacements", "whatif", {"edits": [{"op": "replace_item", "slot": "Amulet", "raw": "Rarity: NORMAL\nGold Amulet"},
                                                  {"op": "replace_item", "slot": "Ring 1", "raw": "Rarity: NORMAL\nRuby Ring"}],
                                        "stats": ["AllDPS"]}),
        ("unknown_item_base", "whatif", {"edits": [{"op": "replace_item", "slot": "Amulet", "raw": "Rarity: NORMAL\nNo Such Base"}],
                                         "stats": ["AllDPS"]}),
        ("unknown_gem", "whatif", {"edits": [{"op": "add_support", "group": 1, "name": "No Such Support"}], "stats": ["AllDPS"]}),
        ("no_socket_group", "whatif", {"edits": [{"op": "set_main", "group": 999}], "stats": ["AllDPS"]}),
    ]


# @spec CAP-09#11, CAP-09#10
def run_errors(orc, cands):
    out = {}
    for name, method, params in error_cases(cands):
        try:
            orc.call(method, **params)
            out[name] = {"code": None, "message": "no error raised"}
        except EngineError as ex:
            out[name] = {"code": ex.code, "message": str(ex)}
    return out


# Run one op on the loaded+setup build; `ctx` carries the unit's candidate rows and earlier op results.
# @spec CAP-09#4, CAP-09#5, CAP-09#7.1, CAP-09#7.3, CAP-09#7.4, CAP-09#9, CAP-09#13, CAP-12#6.3
def run_op(orc, op, labels, ctx):
    kind = op["op"]
    stats = op.get("stats")
    if kind in ("whatif_batch", "path_power", "errors") and "rows" not in ctx:
        ctx["rows"] = orc.call("candidates", allocated=True)["rows"]
    if kind == "candidates":
        r = orc.call("candidates", allocated=op.get("allocated", False))
        if op.get("allocated"):
            ctx["rows"] = r["rows"]
        keep = op.get("rows", True)
        if keep == "alloc":
            r["rows"] = [x for x in r["rows"] if x["alloc"]]
        elif not keep:
            r.pop("rows")
        return r
    if kind == "nodepower":
        kw = {k: op[k] for k in ("stats", "max_depth", "allocated", "verify_keys") if k in op}
        return orc.call("nodepower", **kw)
    if kind == "whatif_batch":
        if "items" in op:
            items = [{"id": it["id"], "edits": resolve_edits(labels, it["edits"])} for it in op["items"]]
        elif "top" in op:
            t = op["top"]
            ids = [row["id"] for row in ctx["results"][t["of"]]["tables"][t["stat"]][:t["n"]]]
            items = node_items([{"id": i, "alloc": False} for i in ids])
        elif "split_of" in op.get("select", {}):
            sel = op["select"]
            ids = []
            for sk in ctx["results"][sel["split_of"]]["split_keys"]:
                if sk["differs"]:
                    ids += [ck["ids"][0] for ck in sk["cache_keys"]]
            by_id = {r["id"]: r for r in ctx["rows"]}
            items = node_items([by_id[i] for i in sorted(set(ids))][:sel["n"] * 2])
        else:
            sel = op["select"]
            rows = select_rows(ctx["rows"], sel)
            items = node_items(rows)
        kw = {"items": items}
        if stats:
            kw["stats"] = stats
        return orc.call("whatif_batch", **kw)
    if kind == "path_power":
        ids = []
        for sel in op["select"]:
            ids += [r["id"] for r in select_rows(ctx["rows"], sel) if r["id"] not in ids]
        return orc.call("path_power", ids=sorted(ids), stats=stats)
    if kind == "anoint_sweep":
        kw = {k: op[k] for k in ("sample", "ids", "stats", "rank_stat") if k in op}
        return orc.call("anoint_sweep", **kw)
    if kind == "support_sweep":
        kw = {k: op[k] for k in ("stats", "rank_stat", "limit") if k in op}
        return orc.call("support_sweep", group=C5.resolve(labels, op["group"]), **kw)
    if kind == "config_sweep":
        kw = {k: op[k] for k in ("stats", "rank_stat", "var", "values") if k in op}
        return orc.call("config_sweep", **kw)
    if kind == "errors":
        return run_errors(orc, ctx["rows"])
    if kind == "invariants":
        return orc.call("invariants")
    raise ValueError(f"unknown unit op {kind!r}")


# One unit: fresh load, setup (labels resolved), every op in order.
# @spec CAP-09#5, CAP-09#6.1, CAP-09#6.3, CAP-12#6.2, CAP-12#6.3
def run_unit(orc, load_kw, unit):
    t0 = time.perf_counter()
    info = S.strip_timing(orc.call("load", **load_kw))
    labels = orc.call("labels")
    st = unit["setup"]
    ctx_kw = {}
    if "main" in st:
        ctx_kw["main"] = C5.resolve(labels, st["main"])
    if "fulldps" in st:
        ctx_kw["fulldps"] = [C5.resolve(labels, g) for g in st["fulldps"]] if isinstance(st["fulldps"], list) else st["fulldps"]
    setup = orc.call("setup", **ctx_kw)
    ctx = {"results": {}}
    op_ms = {}
    for op in unit["ops"]:
        to = time.perf_counter()
        ctx["results"][op["id"]] = run_op(orc, op, labels, ctx)
        op_ms[op["id"]] = (time.perf_counter() - to) * 1000
    entry = {"unit": unit, "info": info, "labels": labels, "params": ctx_kw, "setup": setup,
             "unparsed": orc.call("unparsed"), "results": ctx["results"]}
    return entry, {"total": (time.perf_counter() - t0) * 1000, "ops": op_ms}


# ---------------------------------------------------------------- checks over a captured unit
# @spec CAP-12#16.1, CAP-09#13
def invariant_failures(units, where=""):
    bad = []
    for uid, u in units.items():
        for oid, r in u["results"].items():
            if u_op(u, oid)["op"] == "invariants":
                for name, v in r.items():
                    if not v["ok"]:
                        bad.append(f"{where}{uid}/{oid}: {name}: {v.get('message')}")
            elif u_op(u, oid)["op"] == "nodepower":
                for kc in r["key_checks"]:
                    if not kc["same"]:
                        bad.append(f"{where}{uid}/{oid}: cache key {kc['first']}..{kc['last']} shared value not reproduced")
            elif u_op(u, oid)["op"] == "errors":
                for name, e in r.items():
                    if not e["code"]:
                        bad.append(f"{where}{uid}/{oid}: {name}: expected a diagnostic, none raised")
    return bad


# @spec CAP-12#6.3
def u_op(unit_entry, oid):
    return next(o for o in unit_entry["unit"]["ops"] if o["id"] == oid)


# Base DPS must be > 0 (offence/defence divides by it) and every nodepower split total consistent.
# @spec CAP-09#7.2, CAP-09#7.3, CAP-09#10
def build_failures(bid, units, expect):
    fails = []
    best_split = 0
    for uid, u in units.items():
        if not u["setup"]["base"]["AllDPS"]["before"] > 0:
            fails.append(f"{bid}/{uid}: base AllDPS {u['setup']['base']['AllDPS']['before']!r} is not > 0")
        for oid, r in u["results"].items():
            if u_op(u, oid)["op"] == "nodepower":
                best_split = max(best_split, r["split_differs"])
                if r["evals"] != r["unique_cache_keys"]:
                    fails.append(f"{bid}/{uid}/{oid}: evals {r['evals']} != unique_cache_keys {r['unique_cache_keys']}")
    if best_split < expect.get("min_split_differs", 0):
        fails.append(f"{bid}: split_differs {best_split} < {expect['min_split_differs']} (Patch 0002 not exercised)")
    return fails


# @spec CAP-09#7.1, CAP-09#7.2, CAP-12#6.4
def moon_anchor_failures(units):
    c = units["g4_whatif"]["results"]["candidates"]
    ok = c["candidates"] >= MIN_CANDIDATES and 0 < c["unique_keys"] <= c["unique_cache_keys"] <= c["candidates"]
    return [] if ok else [f"g4 candidates {c['candidates']} / {c['unique_keys']} / {c['unique_cache_keys']}"]


# ---------------------------------------------------------------- capture
# @spec CAP-12#6.2, CAP-12#6.4, CAP-09#7.3, CAP-09#9
def capture_moonlaif(pool):
    t0 = time.perf_counter()
    text = open(rel(MOON_INPUT), encoding="utf-8").read()
    units, timing = {}, {}
    for u in MOON_UNITS:
        units[u["id"]], timing[u["id"]] = run_unit(pool.next(), {"json": text}, u)
    snap = header("moonlaif", pool.ready)
    snap.update({
        "corpus_id": "moonlaif",
        "input": {"path": MOON_INPUT, "format": "ggg_json", "sha256": S.sha256_file(rel(MOON_INPUT))},
        "anchor_failures": moon_anchor_failures(units),
        "unit_order": [u["id"] for u in MOON_UNITS], "units": units,
        # Real GGG character: its Charm/Unique lines PoB2 cannot parse are recorded per unit, not gated
        # (the 0-unparsed gate applies to synthetic adversarial builds only, as in Phases 3-5).
        "invariant_failures": invariant_failures(units),
        "build_failures": build_failures("moonlaif", units, {}),
    })
    return C4.finish(snap, t0, pool, {"units_ms": timing})


# @spec CAP-12#6.1, CAP-12#6.2, CAP-12#6.3, CAP-09#7.2, CAP-09#7.4, CAP-09#9
def capture_adversarial(pool, regen=False):
    t0 = time.perf_counter()
    recipes = load_recipes(ADV_RECIPES)
    builds, generated, timing, inv, bfail, unparsed = {}, [], {}, [], [], []
    for b in recipes["builds"]:
        path = C2.xml_path(b, ADV_DIR)
        units, utiming = {}, {}
        for i, u in enumerate(b["evaluate"]):
            orc = pool.next()
            if i == 0:
                xml, made = C2.ensure_xml(orc, b, path, regen)
                if made:
                    generated.append(b["id"])
            units[u["id"]], utiming[u["id"]] = run_unit(orc, {"xml": xml, "name": b["id"]}, u)
        builds[b["id"]] = {
            "intent": b["intent"], "traps": b.get("traps", []),
            "input": {"path": path, "format": "pob_xml", "sha256": S.sha256_file(rel(path))},
            "recipe_sha256": C2.recipe_hash(b), "main": b["recipe"]["main"], "expect": b.get("expect", {}),
            "unit_order": [u["id"] for u in b["evaluate"]], "units": units,
        }
        inv += invariant_failures(units, f"{b['id']}/")
        bfail += build_failures(b["id"], units, b.get("expect", {}))
        unparsed += [f"{b['id']}/{uid}: {u['unparsed']}" for uid, u in units.items() if u["unparsed"]]
        timing[b["id"]] = utiming
    snap = header("adversarial", pool.ready)
    snap.update({"recipes": {"path": ADV_RECIPES, "sha256": S.sha256_file(rel(ADV_RECIPES))},
                 "build_order": [b["id"] for b in recipes["builds"]], "builds": builds,
                 "unparsed_failures": unparsed, "invariant_failures": inv, "build_failures": bfail})
    return C4.finish(snap, t0, pool, {"builds_ms": timing, "generated_xml": generated})


# ---------------------------------------------------------------- validation / write
REQUIRED = ("schema", "kind", "phase", "precision", "fork_commit", "oracle_commit", "oracle", "oracle_diagnostics",
            "capture_time", "timing", "content_sha256", "invariant_failures", "build_failures")


# @spec CAP-12#5, CAP-12#4
def validate(text):
    """Problems with a Phase 6 snapshot text ([] = clean): schema, canonical 17g floats, content hash, failures."""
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
    for key, word in (("invariant_failures", "probe invariants failed"), ("build_failures", "build checks failed"),
                      ("anchor_failures", "moonlaif anchor mismatch"), ("unparsed_failures", "unparsed modifier lines")):
        if snap.get(key):
            probs.append(f"{word}: {snap[key][:3]}")
    return probs


# Split an exact diff into (strict, tolerated): tolerated = finite float pair on an EHP-derived path, rel_err <= tol.
# @spec CAP-12#5, CAP-09#8
def split_ehp_drift(drift, markers=EHP_MARKERS, tol=EHP_REL_TOL):
    strict, tolerated = [], []
    for p, a, b in drift:
        num = all(isinstance(x, (int, float)) and not isinstance(x, bool) for x in (a, b))
        ehp = any(m in p + "." for m in markers)
        if num and ehp and math.isfinite(a) and math.isfinite(b):
            r = abs(a - b) / max(abs(a), abs(b)) if a != b else 0.0
            if r <= tol:
                tolerated.append((p, a, b, r))
                continue
        strict.append((p, a, b))
    return strict, tolerated


# @spec CAP-12#11, CAP-12#5
def write_or_check(snap, path, check):
    text = S.dumps(snap)
    probs = validate(text)
    if probs:
        for p in probs:
            print(f"capture_phase6_oracle: invalid capture {path}: {p}", file=sys.stderr)
        if not check:
            with open(rel(path) + ".rejected", "w", encoding="ascii", newline="\n") as f:
                f.write(text)
            print(f"capture_phase6_oracle: rejected capture kept at {path}.rejected", file=sys.stderr)
        return 1
    full = rel(path)
    prev = S.loads(open(full).read()) if os.path.exists(full) else None
    drift = S.diff(core(prev), core(snap)) if prev else None
    if check:
        if prev is None:
            print(f"capture_phase6_oracle: no stored snapshot at {path}", file=sys.stderr)
            return 1
        same_bytes = S.dumps(core(prev)) == S.dumps(core(snap))
        strict, tolerated = split_ehp_drift(drift or [])
        if strict or (not same_bytes and not tolerated):
            print(f"DRIFT {path}: {len(strict)} strict difference(s) vs live oracle (byte-identical core: {same_bytes})")
            for p, a, b in strict[:40]:
                print(f"  {p}: stored={a!r} live={b!r}")
            return 1
        if tolerated:
            worst = max(tolerated, key=lambda t: t[3])
            print(f"STABLE {path}: all non-EHP content bitwise identical; {len(tolerated)} EHP float(s) differ by LuaJIT "
                  f"pairs() summation order, max rel_err {worst[3]:.3e} (<= {EHP_REL_TOL:g}), "
                  f"max {max(C5.ulps(t[1], t[2]) for t in tolerated)} ULP at {worst[0]}")
            for p, a, b, r in tolerated[:EHP_TOP_N]:
                print(f"  ~ {p}: stored={a!r} live={b!r} rel={r:.3e} ulp={C5.ulps(a, b)}")
            return 0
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
          f"bytes={len(text)} content_sha256={snap['content_sha256'][:16]} wall={snap['timing']['oracle_wall_ms'] / 1000:.1f}s "
          f"processes={snap['timing']['oracle_processes']} [{status}]")
    return 0


# @spec CAP-12#4, CAP-12#5, CAP-12#6.1
def selftest():
    fails = 0
    total = 0

    # @spec CAP-12#4
    def check(name, cond):
        nonlocal fails, total
        total += 1
        fails += not cond
        print(f"{'PASS' if cond else 'FAIL'} {name}")

    snap = {"schema": SCHEMA, "kind": "t", "phase": 6, "precision": 17, "fork_commit": "a", "oracle_commit": "a",
            "oracle": {"float_digits": 17}, "oracle_diagnostics": {}, "capture_time": "t", "timing": {},
            "invariant_failures": [], "build_failures": [], "v": 48.558758314855879}
    snap["content_sha256"] = S.content_hash(snap)
    text = S.dumps(snap)
    check("valid snapshot validates clean", validate(text) == [])
    check("truncated (15-digit) literal flagged",
          any("precision_too_low" in p for p in validate(text.replace("48.558758314855879", "48.5587583148559"))))
    check("edited value fails content hash",
          any("content_sha256" in p for p in validate(text.replace("48.558758314855879", "48.558758314855893"))))
    check("phase-5 schema rejected", any("schema" in p for p in validate(S.dumps(dict(snap, schema=C5.SCHEMA)))))
    for key, word in (("invariant_failures", "invariants"), ("build_failures", "build checks"),
                      ("anchor_failures", "anchor"), ("unparsed_failures", "unparsed")):
        bad = dict(snap, **{key: ["x"]})
        bad["content_sha256"] = S.content_hash(bad)
        check(f"{key} flagged", any(word in p for p in validate(S.dumps(bad))))
    r = load_recipes(ADV_RECIPES)
    check(f"{ADV_RECIPES}: 4 builds p6_01..p6_04", [b["id"][:5] for b in r["builds"]] == [f"p6_0{i}" for i in range(1, 5)])
    check("restart cadence is 2 units", RESTART_EVERY == 2)
    check("spaced picks are deterministic and evenly spread", spaced(list(range(10)), 3) == [0, 3, 6]
          and spaced([1, 2], 5) == [1, 2])
    rows = [{"id": 1, "alloc": False, "dist": 1, "asc": None, "depends_len": 0},
            {"id": 2, "alloc": False, "dist": 3, "asc": None, "depends_len": 0},
            {"id": 3, "alloc": False, "dist": 3, "asc": "Titan", "depends_len": 0},
            {"id": 4, "alloc": True, "dist": 0, "asc": None, "depends_len": 4}]
    check("select_rows filters alloc / dist / asc / depends",
          [x["id"] for x in select_rows(rows, {"alloc": False, "dmin": 2, "dmax": 5, "asc": False, "n": 9})] == [2]
          and [x["id"] for x in select_rows(rows, {"alloc": True, "depends_min": 2, "n": 9})] == [4])
    check("node_items add / remove by alloc", node_items(rows[3:4] + rows[:1]) == [
        {"id": "4", "edits": [{"op": "remove_nodes", "ids": [4]}]}, {"id": "1", "edits": [{"op": "add_nodes", "ids": [1]}]}])
    check("edit group labels resolve", resolve_edits(["A", "B"], [{"op": "add_support", "group": "B", "name": "x"}, {"op": "toggle_flask"}])
          == [{"op": "add_support", "group": 2, "name": "x"}, {"op": "toggle_flask"}])
    unit = {"unit": {"ops": [{"id": "i", "op": "invariants"}, {"id": "e", "op": "errors"}]},
            "results": {"i": {"noop": {"ok": False, "message": "m"}}, "e": {"x": {"code": None}}}}
    check("invariant_failures names unit/op/test and silent error cases",
          invariant_failures({"u": unit}, "b/") == ["b/u/i: noop: m", "b/u/e: x: expected a diagnostic, none raised"])
    d = [("units.g4.results.w.0.stats.TotalEHP.delta", 2627.685517241379, math.nextafter(2627.685517241379, 0)),
         ("units.g4.results.np.tables.offence/defence.3.defence", 0.25, math.nextafter(0.25, 1)),
         ("units.g4.results.w.0.stats.TotalEHP.delta", 2627.6855, 2627.6856),
         ("units.g4.results.w.0.stats.AllDPS.delta", 1.0, 1.0000000000000002),
         ("units.g4.results.w.0.stats.TotalEHP.absent", "a", "b")]
    st, tol = split_ehp_drift(d)
    check("1-ULP EHP / defence drift tolerated; large EHP, DPS and non-float drift stay strict",
          [t[0] for t in tol] == [d[0][0], d[1][0]] and [t[1] for t in st] == [2627.6855, 1.0, "a"])
    print(f"{'OK' if not fails else 'FAILED'}: {total - fails}/{total} passed")
    return 1 if fails else 0


# @spec CAP-12#11, CAP-12#4
def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0], formatter_class=argparse.RawDescriptionHelpFormatter,
                                 epilog=__doc__.split("\n", 2)[2])
    ap.add_argument("--only", choices=("moonlaif", "adversarial"))
    ap.add_argument("--regen", action="store_true", help="rebuild Phase 6 XML fixtures from their recipes")
    ap.add_argument("--check", action="store_true", help="re-capture and compare with stored snapshots, write nothing")
    ap.add_argument("--selftest", action="store_true")
    a = ap.parse_args()
    if a.selftest:
        return selftest()
    corpus = S.load_corpus()
    pinned = corpus["fork"]["commit"]
    head = S.fork_commit()
    if head != pinned:
        print(f"capture_phase6_oracle: parity.commit_mismatch: fork at {head}, corpus pins {pinned}", file=sys.stderr)
        return 2
    if S.sha256_file(rel(MOON_INPUT)) != S.corpus_entry(corpus, "moonlaif")["input"]["sha256"]:
        print("capture_phase6_oracle: moonlaif input sha256 differs from corpus", file=sys.stderr)
        return 2
    regen = a.regen and not a.check
    rc = 0
    try:
        if a.only in (None, "moonlaif"):
            with new_pool() as pool:
                rc |= write_or_check(capture_moonlaif(pool), MOON_SNAP, a.check)
        if a.only in (None, "adversarial"):
            with new_pool() as pool:
                rc |= write_or_check(capture_adversarial(pool, regen=regen), ADV_SNAP, a.check)
    except EngineError as ex:
        print(f"capture_phase6_oracle: parity.oracle_error: {ex.code}: {ex} {ex.detail}", file=sys.stderr)
        return 2
    return rc


if __name__ == "__main__":
    sys.exit(main())
