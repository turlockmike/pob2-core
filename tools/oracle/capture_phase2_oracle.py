#!/usr/bin/env python3
"""capture_phase2_oracle.py — capture Phase 2 offence oracle ground truth (17-digit) for moonlaif, the Phase 2 corpus and the adversarial builds.

USAGE
  tools/oracle/capture_phase2_oracle.py              capture all snapshots (generates missing XML fixtures)
  tools/oracle/capture_phase2_oracle.py --regen      rebuild every Phase 2 XML fixture from its recipe first
                                                     (and refresh the corpus.json entries' sha256)
  tools/oracle/capture_phase2_oracle.py --only moonlaif|corpus|adversarial
  tools/oracle/capture_phase2_oracle.py --check      re-capture live and diff against the stored snapshots (no write)
  tools/oracle/capture_phase2_oracle.py --selftest   offline unit checks of the snapshot helpers (no oracle)

Drives tools/oracle/lua/phase2_server.lua (pob2core.phase2_probe over PoB2 at the pinned fork commit, 17-digit
floats). Every build x variant starts from a fresh `load` of the stored input; a variant then applies a CAP-10
boss preset (mapping/pinnacle/uber via the ConfigTab dropdown path), config inputs and/or custom modifiers, and
every listed socket group is evaluated as the main skill (MAIN env + CALCS env). Outputs:
  fixtures/snapshots/moonlaif.phase2.oracle.json       moonlaif groups 5 (Frost Bomb), 2, 6, 9 x saved/mapping/pinnacle/uber
  fixtures/snapshots/<id>.phase2.oracle.json           Phase 2 gating corpus builds (phase2_attack, phase2_dot)
  fixtures/<id>.xml                                    corpus XML (build:SaveDB) built from fixtures/phase2_corpus.recipes.json
  fixtures/adversarial/phase2_adversarial.oracle.json  unseen adversarial offence builds
  fixtures/adversarial/<id>.xml                        adversarial XML built from phase2_adversarial.recipes.json
`content_sha256` excludes capture_time/timing. Exit: 0 ok, 1 drift (--check) or validation failure, 2 oracle/setup error.
"""
import argparse
import hashlib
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
import pob2core  # noqa: E402
from pob2core import EngineError  # noqa: E402
from pob2core import snapshot as S  # noqa: E402

SCHEMA = "pob2-oracle-phase2/1"
RECIPE_SCHEMA = "pob2-phase2-recipes/1"
PHASE = 2
SERVER = os.path.join(pob2core.LUA_DIR, "phase2_server.lua")
PROBE_LUA = os.path.join(pob2core.LUA_DIR, "pob2core", "phase2_probe.lua")
PROBE1_LUA = os.path.join(pob2core.LUA_DIR, "pob2core", "phase1_probe.lua")
MOON_INPUT = "fixtures/moonlaif.char.json"
MOON_SNAP = "fixtures/snapshots/moonlaif.phase2.oracle.json"
MOON_GROUPS = [5, 2, 6, 9]
MOON_ANCHOR = {"group": 5, "skill": "FrostBombPlayer", "TotalDPS": 575.60316666666677, "CombinedDPS": 575.60316666666677}
CORPUS_RECIPES = "fixtures/phase2_corpus.recipes.json"
ADV_DIR = "fixtures/adversarial"
ADV_RECIPES = f"{ADV_DIR}/phase2_adversarial.recipes.json"
ADV_SNAP = f"{ADV_DIR}/phase2_adversarial.oracle.json"
PRESET_VARIANTS = [{"id": "saved"}, {"id": "mapping", "preset": "mapping"}, {"id": "pinnacle", "preset": "pinnacle"},
                   {"id": "uber", "preset": "uber"}]
rel = C1.rel
core = C1.core


class Phase2Oracle(C1.Phase1Oracle):
    """One warm phase2_server.lua process (17-digit floats); call/log/close come from the Phase 1 client."""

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


# @spec CAP-12#4, CAP-12#5
def header(kind, pins):
    commit = S.fork_commit()
    lua = pob2core.LUA_DIR
    return {
        "schema": SCHEMA, "kind": kind, "phase": PHASE, "precision": S.PRECISION,
        "fork_commit": commit, "oracle_commit": commit, "pack_hash": None,
        "oracle": {
            "engine": "pob2core-v0 + phase1_probe + phase2_probe", "version": pins["version"],
            "probe_version": pins["probe_version"], "phase1_probe_version": pins["phase1_probe_version"],
            "luajit": S._luajit_version(), "float_digits": 17,
            "phase2_server_lua_sha256": S.sha256_file(SERVER), "phase2_probe_lua_sha256": S.sha256_file(PROBE_LUA),
            "phase1_probe_lua_sha256": S.sha256_file(PROBE1_LUA),
            "init_lua_sha256": S.sha256_file(os.path.join(lua, "pob2core", "init.lua")),
            "corrections": S.correction_ids(), "corrections_lua_sha256": S.sha256_file(S.CORRECTIONS_LUA),
        },
    }


# ---------------------------------------------------------------- recipes + variants
# @spec CAP-12#6.1
def load_recipes(path):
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
    return d


# @spec CAP-12#6.1
def recipe_hash(build):
    return hashlib.sha256(S.dumps(build["recipe"]).encode()).hexdigest()


# @spec CAP-12#6.1, CAP-12#11
def xml_path(build, default_dir):
    return build.get("xml") or f"{default_dir}/{build['id']}.xml"


# @spec CAP-12#6.1, CAP-12#11
def ensure_xml(orc, build, path, regen):
    """Return the fixture XML for a recipe, generating it through PoB2 (construct + SaveDB) when missing or --regen."""
    full = rel(path)
    if regen or not os.path.exists(full):
        res = orc.call("construct", recipe=build["recipe"])
        with open(full, "w", encoding="utf-8", newline="\n") as f:
            f.write(res["xml"])
        with open(full[:-4] + ".construct.json", "w", encoding="ascii", newline="\n") as f:
            f.write(S.dumps({"id": build["id"], "recipe_sha256": recipe_hash(build), "log": res["log"]}))
        return res["xml"], True
    return open(full, encoding="utf-8").read(), False


# Apply one variant on a freshly loaded build: boss preset, then config inputs, then custom modifiers.
# @spec CAP-10#6.4, CAP-12#6.2
def apply_variant(orc, variant):
    if "preset" in variant:
        orc.call("set_preset", preset=variant["preset"])
    if "config" in variant:
        orc.call("set_config", config=variant["config"])
    if "custom_mods" in variant:
        orc.call("set_custom_mods", text=variant["custom_mods"])


# Every variant x evaluated group of one stored build; skill resolution captured on the saved variant.
# @spec CAP-12#6.2, CAP-12#6.3, CAP-08#10.2, CAP-06#10.1
def capture_variants(orc, load_kw, variants, groups_of):
    out, timing = {}, {}
    for v in variants:
        tv = time.perf_counter()
        info = S.strip_timing(orc.call("load", **load_kw))
        apply_variant(orc, v)
        labels = orc.call("labels")
        groups = groups_of(labels)
        entry = {"variant": v, "info": info, "labels": labels, "evaluated_groups": groups,
                 "custom_mods": orc.call("custom_mods"), "unparsed": orc.call("unparsed")}
        if v["id"] == "saved":
            entry["skills"] = orc.call("skills")
        entry["evaluations"] = orc.call("evaluate", groups=groups)
        out[v["id"]] = entry
        timing[v["id"]] = (time.perf_counter() - tv) * 1000
    return out, timing


# @spec CAP-12#6.1
def labels_to_groups(wanted):
    # @spec CAP-12#6.1
    def resolve(labels):
        missing = [w for w in wanted if w not in labels]
        if missing:
            raise EngineError({"code": "bad_fixture", "message": f"socket groups not found by label: {missing}"})
        return [labels.index(w) + 1 for w in wanted]
    return resolve


# ---------------------------------------------------------------- moonlaif
# @spec CAP-06#10.5, CAP-08#10.2, CAP-12#6.4, CAP-12#6.2
def capture_moonlaif(orc):
    t0 = time.perf_counter()
    text = open(rel(MOON_INPUT), encoding="utf-8").read()
    variants, timing = capture_variants(orc, {"json": text}, PRESET_VARIANTS, lambda labels: list(MOON_GROUPS))
    snap = header("moonlaif", orc.ready)
    snap.update({
        "corpus_id": "moonlaif",
        "input": {"path": MOON_INPUT, "format": "ggg_json", "sha256": S.sha256_file(rel(MOON_INPUT))},
        "anchor": MOON_ANCHOR, "evaluated_groups": MOON_GROUPS,
        "variant_order": [v["id"] for v in PRESET_VARIANTS], "variants": variants,
    })
    return C1.finish(snap, t0, orc, {"variants_ms": timing})


# ---------------------------------------------------------------- recipe builds (corpus + adversarial)
# @spec CAP-12#6.1, CAP-12#6.2, CAP-12#6.3, CAP-08#10.2
def capture_build(orc, b, path, recipes_path, regen):
    xml, made = ensure_xml(orc, b, path, regen)
    variants, timing = capture_variants(orc, {"xml": xml, "name": b["id"]}, b["variants"], labels_to_groups(b["evaluate"]))
    return {
        "intent": b["intent"], "traps": b.get("traps", []),
        "input": {"path": path, "format": "pob_xml", "sha256": S.sha256_file(rel(path))},
        "recipes": {"path": recipes_path, "sha256": S.sha256_file(rel(recipes_path))},
        "recipe_sha256": recipe_hash(b), "main": b["recipe"]["main"], "evaluate": b["evaluate"],
        "variant_order": [v["id"] for v in b["variants"]], "variants": variants,
    }, made, timing


# @spec CAP-12#6.1, CAP-08#10.2
def capture_corpus_build(orc, b, regen):
    t0 = time.perf_counter()
    body, made, timing = capture_build(orc, b, xml_path(b, "fixtures"), CORPUS_RECIPES, regen)
    snap = header("corpus", orc.ready)
    snap.update({"corpus_id": b["id"], **body})
    return C1.finish(snap, t0, orc, {"variants_ms": timing, "generated_xml": made})


# @spec CAP-12#6.1, CAP-12#6.2
def capture_adversarial(orc, regen=False):
    t0 = time.perf_counter()
    recipes = load_recipes(ADV_RECIPES)
    builds, generated, timing = {}, [], {}
    for b in recipes["builds"]:
        tb = time.perf_counter()
        body, made, _ = capture_build(orc, b, xml_path(b, ADV_DIR), ADV_RECIPES, regen)
        builds[b["id"]] = body
        if made:
            generated.append(b["id"])
        timing[b["id"]] = (time.perf_counter() - tb) * 1000
    snap = header("adversarial", orc.ready)
    snap.update({"recipes": {"path": ADV_RECIPES, "sha256": S.sha256_file(rel(ADV_RECIPES))},
                 "build_order": [b["id"] for b in recipes["builds"]], "builds": builds})
    return C1.finish(snap, t0, orc, {"builds_ms": timing, "generated_xml": generated})


# ---------------------------------------------------------------- corpus.json entries
CORPUS_META = {
    "phase2_attack": {
        "archetype_tags": ["attack", "bow", "projectile", "crit", "accuracy", "conversion", "gain_as_extra", "supports"],
        "coverage_reason": "Phase 2 attack archetype (CAP-12 §6.1): weapon local hit damage, crit, accuracy vs evasion "
                           "(hit chance < 100), skill + global conversion and gain-as-extra, attack supports; exercises "
                           "offence paths moonlaif (spell/minion) does not.",
    },
    "phase2_dot": {
        "archetype_tags": ["dot", "ignite", "poison", "bleed", "chaos_dot", "ailments", "spell", "attack", "supports"],
        "coverage_reason": "Phase 2 DoT / ailment archetype (CAP-12 §6.1): ignite from a fire spell, stacking poison and "
                           "bleed from bow hits, a chaos DoT skill, ailment magnitude/duration/faster mods and ailment "
                           "chance vs enemy threshold; exercises CAP-08 §6.4 ailment math.",
    },
}


# Upsert the Phase 2 corpus entries (gating_phase 2) from their snapshots; returns the problems found.
# @spec CAP-12#6.1, CAP-12#5
def corpus_entries(snaps):
    out = {}
    for cid, snap in snaps.items():
        saved = snap["variants"]["saved"]
        info = saved["info"]
        sk = saved["skills"]
        out[cid] = {
            "id": cid,
            "input": {"path": snap["input"]["path"], "format": "pob_xml", "sha256": snap["input"]["sha256"]},
            "format": "pob_xml", "game_version": "1.0", "tree_version": info["treeVersion"], "gating_phase": PHASE,
            "provenance": {
                "source": "synthetic: constructed through PoB2's own build APIs (phase1_probe.construct + "
                          "SkillsTab:PasteSocketGroup) and saved with build:SaveDB; no hand edits",
                "recipes": CORPUS_RECIPES, "recipe_sha256": snap["recipe_sha256"], "tree_version": info["treeVersion"],
                "added": "2026-11-28",
            },
            "archetype_tags": CORPUS_META[cid]["archetype_tags"], "coverage_reason": CORPUS_META[cid]["coverage_reason"],
            "config_variants": snap["variant_order"],
            "expected": {"class": info["class"], "ascendancy": info["ascendancy"], "level": info["level"],
                         "allocated_nodes": info["allocatedNodes"], "socket_groups": len(sk["groups"]),
                         "tree_version": info["treeVersion"], "main_group": snap["main"]},
            "snapshots": {str(PHASE): f"fixtures/snapshots/{cid}.phase2.oracle.json"},
        }
    return out


# @spec CAP-12#6.1, CAP-12#5
def update_corpus(entries, check):
    """Write (or, with check, verify) the Phase 2 corpus entries in fixtures/corpus.json. Returns problem strings."""
    path = S.DEFAULT_CORPUS
    text = open(path, encoding="utf-8").read()
    corpus = json.loads(text)
    have = {e["id"]: i for i, e in enumerate(corpus["entries"])}
    probs = []
    for cid, e in entries.items():
        if cid in have:
            if corpus["entries"][have[cid]] != e:
                probs.append(f"corpus entry {cid} differs from the capture")
                corpus["entries"][have[cid]] = e
        else:
            probs.append(f"corpus entry {cid} missing")
            corpus["entries"].append(e)
    if not check and probs:
        with open(path + ".tmp", "w", encoding="utf-8", newline="\n") as f:
            f.write(json.dumps(corpus, indent=2, ensure_ascii=False) + "\n")
        os.replace(path + ".tmp", path)
        print(f"updated fixtures/corpus.json: {'; '.join(probs)}")
        return []
    return probs


# ---------------------------------------------------------------- validation / write
REQUIRED = ("schema", "kind", "phase", "precision", "fork_commit", "oracle_commit", "oracle", "oracle_diagnostics",
            "capture_time", "timing", "content_sha256")


# @spec CAP-12#5, CAP-12#4
def validate(text):
    """Problems with a Phase 2 snapshot text ([] = clean): schema, canonical 17g floats, content hash."""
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
    return probs


# @spec CAP-12#11, CAP-12#5
def write_or_check(snap, path, check):
    text = S.dumps(snap)
    probs = validate(text)
    if probs:
        for p in probs:
            print(f"capture_phase2_oracle: invalid capture {path}: {p}", file=sys.stderr)
        return 1
    full = rel(path)
    prev = S.loads(open(full).read()) if os.path.exists(full) else None
    drift = S.diff(core(prev), core(snap), rel=S.LIVE_REL) if prev else None
    if check:
        if prev is None:
            print(f"capture_phase2_oracle: no stored snapshot at {path}", file=sys.stderr)
            return 1
        if drift:
            print(f"DRIFT {path}: {len(drift)} difference(s) vs live oracle")
            for p, a, b in drift[:40]:
                print(f"  {p}: stored={a!r} live={b!r}")
            return 1
        print(f"STABLE {path}: live oracle reproduces the stored snapshot (content_sha256 {snap['content_sha256'][:16]})")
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

    snap = {"schema": SCHEMA, "kind": "t", "phase": 2, "precision": 17, "fork_commit": "a", "oracle_commit": "a",
            "oracle": {"float_digits": 17}, "oracle_diagnostics": {}, "capture_time": "t", "timing": {},
            "v": 575.60316666666677}
    snap["content_sha256"] = S.content_hash(snap)
    text = S.dumps(snap)
    check("valid snapshot validates clean", validate(text) == [])
    check("anchor literal is 17 significant digits", "575.60316666666677" in text)
    check("14-digit literal flagged", any("precision_too_low" in p for p in validate(text.replace("575.60316666666677", "575.60316666667"))))
    check("edited value fails content hash", any("content_sha256" in p for p in validate(text.replace("575.60316666666677", "575.60316666666688"))))
    check("phase-1 schema rejected", any("schema" in p for p in validate(S.dumps(dict(snap, schema=C1.SCHEMA)))))
    check("commit mismatch flagged", any("commit_mismatch" in p for p in validate(S.dumps(dict(snap, oracle_commit="b")))))
    for path, n in ((CORPUS_RECIPES, 2), (ADV_RECIPES, 8)):
        r = load_recipes(path)
        check(f"{path}: {n} builds", len(r["builds"]) == n)
        check(f"{path}: every build evaluates its main group under saved/mapping/pinnacle/uber",
              all(b["recipe"]["main"] in b["evaluate"] and [v["id"] for v in b["variants"]][:4] == ["saved", "mapping", "pinnacle", "uber"]
                  for b in r["builds"]))
    adv = load_recipes(ADV_RECIPES)
    check("adversarial ids are p2_01..p2_08", [b["id"][:5] for b in adv["builds"]] == [f"p2_0{i}" for i in range(1, 9)])
    check("recipe hash stable", recipe_hash(adv["builds"][0]) == recipe_hash(json.loads(json.dumps(adv["builds"][0]))))
    resolve = labels_to_groups(["B", "A"])
    check("labels resolve to 1-based group indexes", resolve(["", "A", "B"]) == [3, 2])
    print(f"{'OK' if not fails else 'FAILED'}: {total - fails}/{total} passed")
    return 1 if fails else 0


# @spec CAP-12#11, CAP-12#4
def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0], formatter_class=argparse.RawDescriptionHelpFormatter,
                                 epilog=__doc__.split("\n", 2)[2])
    ap.add_argument("--only", choices=("moonlaif", "corpus", "adversarial"))
    ap.add_argument("--regen", action="store_true", help="rebuild Phase 2 XML fixtures from their recipes")
    ap.add_argument("--check", action="store_true", help="re-capture and compare with stored snapshots, write nothing")
    ap.add_argument("--selftest", action="store_true")
    a = ap.parse_args()
    if a.selftest:
        return selftest()
    corpus = S.load_corpus()
    pinned = corpus["fork"]["commit"]
    head = S.fork_commit()
    if head != pinned:
        print(f"capture_phase2_oracle: parity.commit_mismatch: fork at {head}, corpus pins {pinned}", file=sys.stderr)
        return 2
    if S.sha256_file(rel(MOON_INPUT)) != S.corpus_entry(corpus, "moonlaif")["input"]["sha256"]:
        print("capture_phase2_oracle: moonlaif input sha256 differs from corpus", file=sys.stderr)
        return 2
    regen = a.regen and not a.check
    rc = 0
    try:
        if a.only in (None, "moonlaif"):
            with Phase2Oracle() as orc:
                rc |= write_or_check(capture_moonlaif(orc), MOON_SNAP, a.check)
        if a.only in (None, "corpus"):
            snaps = {}
            with Phase2Oracle() as orc:
                for b in load_recipes(CORPUS_RECIPES)["builds"]:
                    snap = capture_corpus_build(orc, b, regen)
                    snaps[b["id"]] = snap
                    rc |= write_or_check(snap, f"fixtures/snapshots/{b['id']}.phase2.oracle.json", a.check)
            probs = update_corpus(corpus_entries(snaps), a.check)
            for p in probs:
                print(f"DRIFT fixtures/corpus.json: {p}")
            rc |= 1 if probs else 0
            if not probs and a.check:
                print("STABLE fixtures/corpus.json: Phase 2 entries match the capture")
        if a.only in (None, "adversarial"):
            with Phase2Oracle() as orc:
                rc |= write_or_check(capture_adversarial(orc, regen=regen), ADV_SNAP, a.check)
    except EngineError as ex:
        print(f"capture_phase2_oracle: parity.oracle_error: {ex.code}: {ex} {ex.detail}", file=sys.stderr)
        return 2
    return rc


if __name__ == "__main__":
    sys.exit(main())
