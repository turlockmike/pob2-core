#!/usr/bin/env python3
"""pob2-audit: one-command PoE2 build audit & DPS analyzer for poe.ninja / PoB2 links and XML files.

Fetches any supported build link (poe.ninja profile/builds URL, pob2://poeninja/..., pobb.in,
maxroll, bare share code, or local XML), runs `pob2.exe` (`summary --fulldps all`, `inspect`,
`groups`) in parallel against `packs/poe2-1_0.pack`, compares `pob2.exe` outputs against any
precomputed `<PlayerStat>`/`<MinionStat>` embedded in the XML, and prints a concise single-pass
audit including unparsed mods and unmodelled-mechanic gaps in ~1.5-3 seconds.

Standard library only (Python >= 3.8). `--selftest` runs offline.
"""
import argparse
import concurrent.futures
import importlib.util
import json
import os
import subprocess
import sys
import tempfile
import time
import xml.etree.ElementTree as ET
from pathlib import Path


TOOLS_DIR = Path(__file__).resolve().parent
REPO_ROOT = TOOLS_DIR.parent


def _load_fetch_module():
    spec = importlib.util.spec_from_file_location("pob2_fetch", str(TOOLS_DIR / "pob2-fetch.py"))
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def _find_pob2_exe(override=None):
    candidates = [
        override,
        os.environ.get("POB2_EXE"),
        str(REPO_ROOT / "target" / "release" / "pob2.exe"),
        str(REPO_ROOT / "target" / "release" / "pob2"),
        str(REPO_ROOT / "target" / "debug" / "pob2.exe"),
    ]
    for c in candidates:
        if c and Path(c).is_file():
            return str(Path(c).resolve())
    raise FileNotFoundError("pob2 binary not found (set --pob2 or POB2_EXE)")


def _find_pack(override=None):
    candidates = [
        override,
        os.environ.get("POB2_PACK"),
        str(REPO_ROOT / "packs" / "poe2-1_0.pack"),
        str(REPO_ROOT / "packs" / "poe2-0_5.pack"),
    ]
    for c in candidates:
        if c and Path(c).is_file():
            return str(Path(c).resolve())
    raise FileNotFoundError("PoB2 data pack not found (set --pack or POB2_PACK)")


def _run_pob2_json(exe, pack, args):
    cmd = [exe, "--pack", pack] + args
    proc = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace")
    if proc.returncode != 0:
        raise RuntimeError("pob2 %s failed (rc=%d): %s" % (args[0], proc.returncode, (proc.stderr or proc.stdout)[:400]))
    return json.loads(proc.stdout)


def _parse_xml_meta(xml_text):
    root = ET.fromstring(xml_text)
    build_el = root.find("./Build")
    player_stats = {}
    minion_stats = {}
    if build_el is not None:
        for el in build_el.findall("PlayerStat"):
            k = el.attrib.get("stat")
            v = el.attrib.get("value")
            if k is not None and v is not None:
                player_stats[k] = v
        for el in build_el.findall("MinionStat"):
            k = el.attrib.get("stat")
            v = el.attrib.get("value")
            if k is not None and v is not None:
                minion_stats[k] = v

    # Active item-slot mapping & all raw items (including Weapon Swap)
    items_by_id = {}
    for it in root.findall(".//Items/Item"):
        iid = it.attrib.get("id", "")
        raw_lines = [ln.strip() for ln in (it.text or "").splitlines() if ln.strip()]
        rarity = ""
        name = ""
        base = ""
        for ln in raw_lines:
            if ln.startswith("Rarity:"):
                rarity = ln.split(":", 1)[1].strip()
            elif not name and not ln.startswith(("Rarity:", "Unique ID:", "Item Level:", "Quality:", "Sockets:", "LevelReq:", "Implicits:", "Rune:", "Armour:", "Evasion:", "Energy Shield:", "Spirit:")):
                name = ln
            elif name and not base and not ln.startswith(("Unique ID:", "Item Level:", "Quality:", "Sockets:", "LevelReq:", "Implicits:", "Rune:", "Armour:", "Evasion:", "Energy Shield:", "Spirit:")):
                base = ln
                break
        items_by_id[iid] = {"id": iid, "rarity": rarity, "name": name, "base": base, "lines": raw_lines}

    slots = {}
    active_iset = None
    items_el = root.find("./Items")
    active_id = items_el.attrib.get("activeItemSet", "1") if items_el is not None else "1"
    for iset in root.findall(".//Items/ItemSet"):
        if iset.attrib.get("id", "1") == active_id or active_iset is None:
            active_iset = iset
    if active_iset is not None:
        for sl in active_iset.findall("Slot"):
            iid = sl.attrib.get("itemId", "0")
            if iid and iid != "0":
                slots[sl.attrib.get("name", "")] = iid

    # Skill gems with corruptLevel
    skill_groups_xml = []
    for idx, sk in enumerate(root.findall(".//Skills/SkillSet/Skill"), 1):
        gems = []
        for g in sk.findall("Gem"):
            lvl = int(g.attrib.get("level") or 0)
            clvl = int(g.attrib.get("corruptLevel") or 0) if (g.attrib.get("corruptLevel") or "").isdigit() else 0
            q = int(g.attrib.get("quality") or 0) if (g.attrib.get("quality") or "").isdigit() else 0
            gems.append({
                "name": g.attrib.get("nameSpec") or g.attrib.get("skillId") or "",
                "level": lvl,
                "corrupt_level": clvl,
                "eff_level": lvl + clvl,
                "quality": q,
                "enabled": g.attrib.get("enabled", "true") == "true",
            })
        skill_groups_xml.append({
            "index": idx,
            "enabled": sk.attrib.get("enabled", "true") == "true",
            "slot": sk.attrib.get("slot", ""),
            "label": sk.attrib.get("label", ""),
            "source": sk.attrib.get("source", ""),
            "gems": gems,
        })

    # Tree overrides (Str/Dex/Int travel nodes & variant overrides)
    spec = root.find(".//Tree/Spec")
    attr_counts = {"str": 0, "dex": 0, "int": 0}
    variant_overrides = []
    node_ids = []
    if spec is not None:
        raw_nodes = spec.attrib.get("nodes", "")
        node_ids = [int(x) for x in raw_nodes.split(",") if x.strip().isdigit()]
        for ao in spec.findall(".//Overrides/AttributeOverride"):
            for k, attr in (("str", "strNodes"), ("dex", "dexNodes"), ("int", "intNodes")):
                vals = [x for x in (ao.attrib.get(attr) or "").split(",") if x.strip()]
                attr_counts[k] += len(vals)
        for vo in spec.findall(".//Overrides/VariantOverride"):
            variant_overrides.append(dict(vo.attrib))

    return {
        "build_attrib": dict(build_el.attrib) if build_el is not None else {},
        "xml_player_stats": player_stats,
        "xml_minion_stats": minion_stats,
        "items_by_id": items_by_id,
        "slots": slots,
        "skill_groups_xml": skill_groups_xml,
        "node_ids": node_ids,
        "attr_override_counts": attr_counts,
        "variant_overrides": variant_overrides,
    }


def _to_float(val):
    if val is None:
        return None
    try:
        return float(val)
    except (ValueError, TypeError):
        return None


def _load_tree_nodes(exe, pack, tree_version, node_ids):
    """Map allocated node IDs -> names/kinds/ascendancy using `pob2 tree-layout`."""
    try:
        tl = _run_pob2_json(exe, pack, ["tree-layout", tree_version])
    except Exception:
        return {"ascendancy": [], "keystones": [], "notables": []}
    by_id = {int(n["id"]): n for n in tl.get("nodes", []) if "id" in n}
    asc, ks, nots = [], [], []
    for nid in sorted(set(node_ids)):
        n = by_id.get(nid)
        if not n:
            continue
        name = n.get("name", "")
        kind = (n.get("type") or n.get("kind") or "").lower()
        asc_name = n.get("ascendancyName") or n.get("ascendancy") or ""
        if asc_name:
            asc.append((nid, asc_name, name))
        elif kind == "keystone" or n.get("isKeystone"):
            ks.append((nid, name))
        elif kind == "notable" or n.get("isNotable"):
            nots.append((nid, name))
    return {"ascendancy": asc, "keystones": ks, "notables": nots}


def audit(source, preset="pinnacle", main_group=None, save_path=None, pob2_exe=None, pack_path=None):
    t0 = time.perf_counter()
    exe = _find_pob2_exe(pob2_exe)
    pack = _find_pack(pack_path)

    src_path = Path(source)
    fetched_from = None
    if src_path.is_file():
        raw = src_path.read_text(encoding="utf-8", errors="replace").lstrip("\ufeff")
        if raw.lstrip().startswith("<"):
            xml_text = raw
        else:
            pf = _load_fetch_module()
            xml_text = pf.decode_code(raw)
        xml_file = src_path
        tmp_dir = None
    else:
        pf = _load_fetch_module()
        xml_text = pf.fetch_xml(source)
        fetched_from = source
        if save_path:
            xml_file = Path(save_path)
            xml_file.parent.mkdir(parents=True, exist_ok=True)
            xml_file.write_text(xml_text, encoding="utf-8", newline="\n")
            tmp_dir = None
        else:
            tmp_dir = tempfile.TemporaryDirectory(prefix="pob2_audit_")
            xml_file = Path(tmp_dir.name) / "build.xml"
            xml_file.write_text(xml_text, encoding="utf-8", newline="\n")

    t_fetch = time.perf_counter() - t0
    meta = _parse_xml_meta(xml_text)

    try:
        sum_args = ["summary", str(xml_file), "--fulldps", "all", "--preset", preset]
        if main_group is not None:
            sum_args.extend(["--main", str(main_group)])
        tree_ver = "1_0"
        with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
            f_sum = pool.submit(_run_pob2_json, exe, pack, sum_args)
            f_ins = pool.submit(_run_pob2_json, exe, pack, ["inspect", str(xml_file)])
            f_grp = pool.submit(_run_pob2_json, exe, pack, ["groups", str(xml_file)])
            f_tl = pool.submit(_load_tree_nodes, exe, pack, tree_ver, meta["node_ids"])
            summary = f_sum.result()
            inspect = f_ins.result()
            groups = f_grp.result()
            tree_nodes = f_tl.result()
    finally:
        if tmp_dir is not None:
            tmp_dir.cleanup()

    elapsed_s = time.perf_counter() - t0

    # Collect unparsed item lines, anoints, jewels, key uniques & swap items
    unparsed_lines = []
    active_items = []
    anoints = []
    jewel_details = []
    unique_details = []
    for it in inspect.get("items", []):
        if not it.get("active"):
            continue
        lines = it.get("lines", [])
        item_unparsed = [l["text"] for l in lines if l.get("parse_status") != "parsed"]
        for u in item_unparsed:
            unparsed_lines.append({"slot": it.get("slot"), "item": it.get("name"), "line": u})
        for l in lines:
            txt = l.get("text", "")
            if txt.startswith("Allocates "):
                anoints.append("%s (%s)" % (txt, it.get("slot")))
        slot_s = it.get("slot") or ""
        if slot_s.startswith("Jewel"):
            jewel_details.append({"slot": slot_s, "name": it.get("name"), "mods": [l.get("text", "") for l in lines]})
        elif it.get("rarity") == "UNIQUE" and not slot_s.startswith(("Charm", "Flask")):
            unique_details.append({"slot": slot_s, "name": it.get("name"), "mods": [l.get("text", "") for l in lines if l.get("kind") != "rune"]})
        active_items.append({
            "slot": slot_s,
            "name": it.get("name"),
            "base": it.get("base"),
            "rarity": it.get("rarity"),
            "runes": [r.get("name") for r in it.get("runes", []) if r.get("name") and r.get("name") != "None"],
            "computed": it.get("computed", {}),
            "unparsed": item_unparsed,
        })

    swap_items = []
    for sl_name, iid in meta["slots"].items():
        if "Swap" in sl_name and iid in meta["items_by_id"]:
            it = meta["items_by_id"][iid]
            swap_items.append({"slot": sl_name, "name": it["name"], "base": it["base"], "rarity": it["rarity"]})
            if it["rarity"] == "UNIQUE":
                mod_lines = [ln for ln in it["lines"] if not ln.startswith(("Rarity:", "Unique ID:", "Item Level:", "Quality:", "Sockets:", "LevelReq:", "Implicits:", "Rune:")) and ln not in (it["name"], it["base"])]
                unique_details.append({"slot": sl_name, "name": "%s, %s" % (it["name"], it["base"]), "mods": mod_lines})

    # Detect gaps & warnings automatically
    gaps = []
    all_gem_names = {g["name"] for sg in meta["skill_groups_xml"] for g in sg["gems"] if g["enabled"]}
    if "Summon Squire" in all_gem_names:
        gaps.append("Summon Squire detected: GGG/poe.ninja XML does NOT export Squire's companion equipment panel; Squire DPS is unmodelled (0 in pob2/poe.ninja).")

    timeless_diags = [d for d in summary.get("diagnostics", []) if d.get("code") == "tree.timeless_notable_unmodelled"]
    if timeless_diags:
        gaps.append("Timeless Jewel (%d notables in radius): transformed notables/keystones are unmodelled in pob2-core; trust poe.ninja XML ES/Str/Life where they diverge." % len(timeless_diags))

    unknown_uniques = sorted({d.get("subject", "") for d in inspect.get("diagnostics", []) if d.get("code") == "import.unknown_unique"})
    if unknown_uniques:
        gaps.append("Uniques not in local pack (parsed from stated mods only): %s" % ", ".join(unknown_uniques))

    if unparsed_lines:
        gaps.append("%d unparsed item mod line(s) — check UNPARSED MODS section below." % len(unparsed_lines))

    pl = summary.get("player", {})
    xpl = meta["xml_player_stats"]
    for label, p_key, x_key in [
        ("Strength", "Str", "Str"),
        ("EnergyShield", "EnergyShield", "EnergyShield"),
        ("Life", "Life", "Life"),
        ("TotalEHP", "TotalEHP", "TotalEHP"),
        ("Spirit", "Spirit", "Spirit"),
    ]:
        pv = _to_float(pl.get(p_key))
        xv = _to_float(xpl.get(x_key))
        if pv is not None and xv is not None and max(abs(pv), abs(xv)) > 10:
            diff_pct = abs(pv - xv) / max(abs(xv), 1.0) * 100.0
            if diff_pct >= 10.0:
                gaps.append("%s divergence: pob2=%.0f vs poe.ninja_xml=%.0f (%.0f%% diff)" % (label, pv, xv, diff_pct))

    return {
        "source": source,
        "saved_xml": str(save_path) if save_path else None,
        "preset": preset,
        "timing_s": {"fetch": round(t_fetch, 2), "total": round(elapsed_s, 2)},
        "build": summary.get("build", {}),
        "pob2_player": pl,
        "pob2_minion": summary.get("minion"),
        "pob2_fullDPS": summary.get("fullDPS", []),
        "pob2_reservations": summary.get("reservations", []),
        "xml_player_stats": {k: xpl[k] for k in ("Str", "Dex", "Int", "Life", "EnergyShield", "TotalEHP", "Spirit", "SpiritUnreserved", "FireResist", "ColdResist", "LightningResist", "ChaosResist", "CombinedDPS", "TotalDPS", "FullDPS", "FullDotDPS") if k in xpl},
        "xml_minion_stats": {k: meta["xml_minion_stats"][k] for k in ("TotalDPS", "WithPoisonDPS", "TotalDotDPS", "AverageDamage", "Speed") if k in meta["xml_minion_stats"]},
        "skill_groups": meta["skill_groups_xml"],
        "active_items": active_items,
        "swap_items": swap_items,
        "anoints": anoints,
        "jewel_details": jewel_details,
        "unique_details": unique_details,
        "unparsed_lines": unparsed_lines,
        "tree": {
            "allocated": len(meta["node_ids"]),
            "attr_overrides": meta["attr_override_counts"],
            "variant_overrides": meta["variant_overrides"],
            "ascendancy": tree_nodes["ascendancy"],
            "keystones": tree_nodes["keystones"],
            "notables_count": len(tree_nodes["notables"]),
            "notables": [n[1] for n in tree_nodes["notables"]],
        },
        "gaps": gaps,
    }


def _fmt_num(v, suffix=""):
    f = _to_float(v)
    if f is None:
        return "n/a"
    if abs(f) >= 1_000_000:
        return "%.2fM%s" % (f / 1_000_000.0, suffix)
    if abs(f) >= 10_000:
        return "%.1fk%s" % (f / 1_000.0, suffix)
    if abs(f - round(f)) < 0.05:
        return "%d%s" % (int(round(f)), suffix)
    return "%.1f%s" % (f, suffix)


def print_report(res):
    b = res["build"]
    pl = res["pob2_player"]
    xpl = res["xml_player_stats"]
    xmin = res["xml_minion_stats"]
    t = res["timing_s"]

    print("=== %s (%s) | Lvl %s | preset=%s | %.2fs (fetch %.2fs) ===" % (
        b.get("class", "?"), b.get("ascendancy", "?"), b.get("level", "?"),
        res["preset"], t["total"], t["fetch"],
    ))
    if res["saved_xml"]:
        print("Saved XML: %s" % res["saved_xml"])

    # Vitals comparison
    print("\n[VITALS: pob2.exe 1.0  vs  poe.ninja XML]")
    pairs = [
        ("Str / Dex / Int", "%s / %s / %s" % (_fmt_num(pl.get("Str")), _fmt_num(pl.get("Dex")), _fmt_num(pl.get("Int"))),
         "%s / %s / %s" % (_fmt_num(xpl.get("Str")), _fmt_num(xpl.get("Dex")), _fmt_num(xpl.get("Int")))),
        ("Life / ES / EHP", "%s / %s / %s" % (_fmt_num(pl.get("Life")), _fmt_num(pl.get("EnergyShield")), _fmt_num(pl.get("TotalEHP"))),
         "%s / %s / %s" % (_fmt_num(xpl.get("Life")), _fmt_num(xpl.get("EnergyShield")), _fmt_num(xpl.get("TotalEHP")))),
        ("Res (F/C/L/Ch)", "%s/%s/%s/%s" % (_fmt_num(pl.get("FireResist")), _fmt_num(pl.get("ColdResist")), _fmt_num(pl.get("LightningResist")), _fmt_num(pl.get("ChaosResist"))),
         "%s/%s/%s/%s" % (_fmt_num(xpl.get("FireResist")), _fmt_num(xpl.get("ColdResist")), _fmt_num(xpl.get("LightningResist")), _fmt_num(xpl.get("ChaosResist")))),
        ("Spirit (free)", "%s (%s)" % (_fmt_num(pl.get("Spirit")), _fmt_num(pl.get("SpiritUnreserved"))),
         "%s (%s)" % (_fmt_num(xpl.get("Spirit")), _fmt_num(xpl.get("SpiritUnreserved")))),
    ]
    for lbl, pv, xv in pairs:
        print("  %-16s  pob2: %-24s | ninja_xml: %s" % (lbl, pv, xv))

    # DPS summary
    print("\n[DPS BREAKDOWN (pob2.exe %s)]" % res["preset"])
    print("  Main Skill (G%s %s): Player CombinedDPS=%s | FullDPS=%s (DoT=%s)" % (
        b.get("mainSocketGroup"), b.get("mainSkill") or "?",
        _fmt_num(pl.get("CombinedDPS")), _fmt_num(pl.get("FullDPS")), _fmt_num(pl.get("FullDotDPS")),
    ))
    if res["pob2_minion"]:
        m = res["pob2_minion"]
        print("  Main Minion (%s): CombinedDPS=%s | Hit=%s | Speed=%.2f | Crit=%.1f%% x %.2fx" % (
            m.get("MinionName"), _fmt_num(m.get("CombinedDPS")), _fmt_num(m.get("TotalDPS")),
            m.get("Speed", 0.0), m.get("CritChance", 0.0), m.get("CritMultiplier", 0.0),
        ))
    if xpl.get("CombinedDPS") or xmin.get("TotalDPS") or xpl.get("FullDPS"):
        print("  poe.ninja XML precomputed: Player Combined=%s / Full=%s | Minion Total=%s / WithPoison=%s" % (
            _fmt_num(xpl.get("CombinedDPS")), _fmt_num(xpl.get("FullDPS")),
            _fmt_num(xmin.get("TotalDPS")), _fmt_num(xmin.get("WithPoisonDPS")),
        ))
    rows = sorted(res["pob2_fullDPS"], key=lambda r: float(r.get("dps", 0)) * float(r.get("count", 1)), reverse=True)
    for r in rows[:12]:
        cnt = float(r.get("count", 1))
        dps = float(r.get("dps", 0))
        tot = dps * cnt
        tag = "MINION" if r.get("is_minion") else ("DOT" if r.get("is_derived") else "PLAYER")
        grp = ("G%s" % r["group"]) if "group" in r else "  "
        print("    %-3s [%-6s] %-26s x%-4g -> %10s (%s ea)" % (grp, tag, r.get("name", "?"), cnt, _fmt_num(tot), _fmt_num(dps)))

    # Skill Groups
    print("\n[SKILL GROUPS]")
    main_g = b.get("mainSocketGroup")
    for sg in res["skill_groups"]:
        gems = [g for g in sg["gems"] if g["name"]]
        if not gems:
            continue
        star = "*" if sg["index"] == main_g else " "
        slot_s = (" [%s]" % sg["slot"]) if sg["slot"] else ""
        g_str = " + ".join(
            "%s(L%d%s)" % (g["name"], g["eff_level"], (" Q%d" % g["quality"]) if g["quality"] else "")
            for g in gems
        )
        print(" %sG%-2d%s: %s" % (star, sg["index"], slot_s, g_str))

    # Items
    print("\n[EQUIPPED ITEMS]")
    for it in res["active_items"]:
        runes = (" | Runes: " + ", ".join(it["runes"])) if it["runes"] else ""
        comp = it.get("computed") or {}
        dps_s = (" | wDPS=%.0f APS=%.2f Crit=%.1f%%" % (comp["TotalDPS"], comp.get("AttackRate", 0), comp.get("CritChance", 0))) if comp.get("TotalDPS") else ""
        unp = (" [!%d unparsed]" % len(it["unparsed"])) if it["unparsed"] else ""
        print("  %-14s %-38s (%s)%s%s%s" % (it["slot"], it["name"], it["rarity"], dps_s, runes, unp))
    for sw in res["swap_items"]:
        print("  %-14s %-38s (%s) [WEAPON SWAP]" % (sw["slot"], "%s, %s" % (sw["name"], sw["base"]), sw["rarity"]))

    # Tree
    tr = res["tree"]
    print("\n[PASSIVE TREE: %d nodes | Travel Overrides: Str=%d Dex=%d Int=%d]" % (
        tr["allocated"], tr["attr_overrides"]["str"], tr["attr_overrides"]["dex"], tr["attr_overrides"]["int"],
    ))
    if tr["ascendancy"]:
        print("  Ascendancy: %s" % ", ".join(x[2] for x in tr["ascendancy"]))
    if tr["keystones"]:
        print("  Keystones:  %s" % ", ".join(x[1] for x in tr["keystones"]))
    if tr["notables"]:
        print("  Notables (%d): %s" % (tr["notables_count"], ", ".join(tr["notables"][:20]) + (" ..." if len(tr["notables"]) > 20 else "")))
    if res.get("anoints"):
        print("  Anoints:    %s" % "; ".join(res["anoints"]))

    if res.get("jewel_details") or res.get("unique_details"):
        print("\n[JEWELS & KEY UNIQUES]")
        for j in res.get("jewel_details", []):
            print("  [%s] %s: %s" % (j["slot"], j["name"], " | ".join(j["mods"])))
        seen_u = set()
        for u in res.get("unique_details", []):
            key = (u["name"], tuple(u["mods"]))
            if key in seen_u:
                continue
            seen_u.add(key)
            print("  [%s] %s: %s" % (u["slot"], u["name"], " | ".join(u["mods"])))

    # Unparsed & Gaps
    if res["unparsed_lines"]:
        print("\n[UNPARSED ITEM MODS]")
        for u in res["unparsed_lines"]:
            print("  [%s | %s] %s" % (u["slot"], u["item"], u["line"]))
    if res["gaps"]:
        print("\n[GAPS / UNMODELLED MECHANICS]")
        for g in res["gaps"]:
            print("  ! %s" % g)


def selftest():
    xml = (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<PathOfBuilding2><Build level="90" className="Witch" ascendClassName="Infernalist" mainSocketGroup="1">'
        '<PlayerStat stat="Str" value="100"/><PlayerStat stat="EnergyShield" value="5000"/></Build>'
        '<Tree activeSpec="1"><Spec treeVersion="1_0" nodes=""/></Tree>'
        '<Items activeItemSet="1"><ItemSet id="1"/></Items>'
        '<Skills activeSkillSet="1"><SkillSet id="1"/></Skills>'
        '</PathOfBuilding2>'
    )
    meta = _parse_xml_meta(xml)
    assert meta["xml_player_stats"]["Str"] == "100"
    assert meta["xml_player_stats"]["EnergyShield"] == "5000"
    with tempfile.TemporaryDirectory(prefix="pob2_audit_test_") as td:
        p = Path(td) / "mini.xml"
        p.write_text(xml, encoding="utf-8")
        res = audit(str(p), preset="pinnacle")
        assert res["build"]["level"] == 90
        assert res["build"]["class"] == "Witch"
        assert res["timing_s"]["total"] < 15.0
    print("pob2-audit selftest: PASS (%.2fs)" % res["timing_s"]["total"])
    return 0


def main(argv=None):
    ap = argparse.ArgumentParser(
        prog="pob2-audit.py",
        description="One-command PoE2 build audit & DPS analyzer for poe.ninja, pob2://, pobb.in, or XML.",
    )
    ap.add_argument("source", nargs="?", help="poe.ninja URL, pob2:// URI, pobb.in URL, share code, or local XML path")
    ap.add_argument("--preset", default="pinnacle", choices=["mapping", "boss", "pinnacle", "uber"], help="calc preset (default: pinnacle)")
    ap.add_argument("--main", type=int, default=None, help="override main socket group index")
    ap.add_argument("--save", metavar="FILE", help="save fetched UTF-8 XML to FILE")
    ap.add_argument("--pob2", metavar="EXE", help="override pob2.exe path")
    ap.add_argument("--pack", metavar="PACK", help="override poe2-1_0.pack path")
    ap.add_argument("--json", action="store_true", help="emit machine-readable JSON instead of text report")
    ap.add_argument("--selftest", action="store_true", help="run offline self-test and exit")
    args = ap.parse_args(argv)
    if args.selftest:
        return selftest()
    if not args.source:
        ap.error("SOURCE is required (or --selftest)")
    res = audit(
        args.source,
        preset=args.preset,
        main_group=args.main,
        save_path=args.save,
        pob2_exe=args.pob2,
        pack_path=args.pack,
    )
    if args.json:
        print(json.dumps(res, indent=2))
    else:
        print_report(res)
    return 0


if __name__ == "__main__":
    sys.exit(main())
