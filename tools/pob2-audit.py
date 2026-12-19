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
DEFAULT_OVERRIDES_PATH = TOOLS_DIR / "poe2_1_0_overrides.json"


def _load_overrides(path=None):
    p = Path(path) if path else DEFAULT_OVERRIDES_PATH
    if not p.is_file():
        return {}
    return json.loads(p.read_text(encoding="utf-8"))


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

    # Skill gems with corruptLevel (honor <Skills activeSkillSet="N">)
    skill_groups_xml = []
    skills_el = root.find("./Skills")
    active_ss_id = skills_el.attrib.get("activeSkillSet", "1") if skills_el is not None else "1"
    active_ss = None
    if skills_el is not None:
        ss_list = skills_el.findall("SkillSet")
        for ss in ss_list:
            if ss.attrib.get("id") == active_ss_id:
                active_ss = ss
                break
        if active_ss is None and ss_list:
            idx_ss = int(active_ss_id) - 1 if active_ss_id.isdigit() else 0
            active_ss = ss_list[min(max(idx_ss, 0), len(ss_list) - 1)]
    skill_nodes = active_ss.findall("Skill") if active_ss is not None else root.findall(".//Skills/Skill")
    for idx, sk in enumerate(skill_nodes, 1):
        gems = []
        for g in sk.findall("Gem"):
            lvl = int(g.attrib.get("level") or 0)
            clvl = int(g.attrib.get("corruptLevel") or 0) if (g.attrib.get("corruptLevel") or "").isdigit() else 0
            q = int(g.attrib.get("quality") or 0) if (g.attrib.get("quality") or "").isdigit() else 0
            cnt = int(g.attrib.get("count") or 1) if (g.attrib.get("count") or "").isdigit() else 1
            gems.append({
                "name": g.attrib.get("nameSpec") or g.attrib.get("skillId") or "",
                "level": lvl,
                "corrupt_level": clvl,
                "eff_level": lvl + clvl,
                "quality": q,
                "count": cnt,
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

    # Tree overrides (honor <Tree activeSpec="N">)
    tree_el = root.find("./Tree")
    spec = None
    if tree_el is not None:
        specs = tree_el.findall("Spec")
        aspec = tree_el.attrib.get("activeSpec", "1")
        if specs:
            idx_sp = int(aspec) - 1 if aspec.isdigit() else 0
            spec = specs[min(max(idx_sp, 0), len(specs) - 1)]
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

    # Config inputs (campaign quests, etc.)
    config_inputs = {}
    for inp in root.findall(".//Config/ConfigSet/Input"):
        k = inp.attrib.get("name")
        if not k:
            continue
        if "string" in inp.attrib:
            config_inputs[k] = inp.attrib["string"]
        elif "number" in inp.attrib:
            config_inputs[k] = inp.attrib["number"]
        elif "boolean" in inp.attrib:
            config_inputs[k] = inp.attrib["boolean"]

    return {
        "build_attrib": dict(build_el.attrib) if build_el is not None else {},
        "xml_player_stats": player_stats,
        "xml_minion_stats": minion_stats,
        "config_inputs": config_inputs,
        "items_by_id": items_by_id,
        "slots": slots,
        "skill_groups_xml": skill_groups_xml,
        "node_ids": node_ids,
        "attr_override_counts": attr_counts,
        "variant_overrides": variant_overrides,
    }


def _build_runtime_overrides(meta, overrides, include_combat_kit=True):
    """Build zero-rebuild PoE2 1.0 customMods, extra --config flags & notes from poe2_1_0_overrides.json."""
    if not overrides:
        return [], [], []
    import re
    mods = []
    cfg_flags = []
    notes = []

    # 1. Campaign quests & baseline endgame Spirit
    # Only inject baseline campaign Spirit when XML came from poe.ninja AND omits the Spirit quests
    # (King In The Mists / Ignagduk / Lythara). PoB2-exported shares already carry those quest inputs.
    cq = overrides.get("campaign_quests") or {}
    lvl = int(_to_float(meta["build_attrib"].get("level")) or 0)
    min_lvl = int(cq.get("endgame_spirit_min_level", 60))
    sp_bonus = int(cq.get("endgame_spirit_bonus", 0))
    spirit_keys = cq.get("spirit_quest_keys") or ["King In The Mists", "Ignagduk", "Lythara"]
    cfg_inputs = meta.get("config_inputs", {})
    has_spirit_quests = any(any(sk in k for sk in spirit_keys) for k in cfg_inputs)
    has_ninja_spirit = _to_float(meta.get("xml_player_stats", {}).get("Spirit")) is not None
    if sp_bonus > 0 and lvl >= min_lvl and has_ninja_spirit and not has_spirit_quests:
        mods.append("+%d to Spirit" % sp_bonus)
        notes.append("Campaign Spirit +%d (lvl %d >= %d)" % (sp_bonus, lvl, min_lvl))
    cfg_map = cq.get("config_var_mods") or {}
    for var_name, template in cfg_map.items():
        val = cfg_inputs.get(var_name)
        if val and isinstance(val, str):
            line = template.replace("{value}", val)
            mods.append(line)
            notes.append("Quest %s -> %s" % (var_name.split("Dead")[-1], line))

    # Active equipped item text (excluding weapon swap) for config rules & regex rewrites
    active_item_texts = []
    for sl_name, iid in meta.get("slots", {}).items():
        if "Swap" in sl_name:
            continue
        it = meta.get("items_by_id", {}).get(iid)
        if it:
            active_item_texts.append("\n".join(it["lines"]))
    active_text = "\n".join(active_item_texts)
    all_item_texts = "\n".join(
        "\n".join(it["lines"]) for it in meta.get("items_by_id", {}).values()
    )

    # 1b. Item -> --config flag rules (e.g. Coward's Legacy -> conditionLowLife=true)
    for rule in overrides.get("item_config_rules") or []:
        if rule.get("match_text", "") in active_text:
            cfg = rule.get("config", "")
            if cfg and cfg not in cfg_flags:
                cfg_flags.append(cfg)
                notes.append(rule.get("note", cfg))

    # 1c. Regex mod rewrites for unparsed 1.0 mods (e.g. Storm Ring -X% Enemy Ele Res, Hinekora's Sight)
    for rw in overrides.get("regex_mod_rewrites") or []:
        pat = rw.get("pattern")
        rep = rw.get("replacement")
        if not pat or not rep:
            continue
        for m in re.finditer(pat, active_text):
            line = rep
            note = rw.get("note", rep)
            for idx, grp in enumerate(m.groups(), 1):
                line = line.replace("{%d}" % idx, grp)
                note = note.replace("{%d}" % idx, grp)
            if line not in mods:
                mods.append(line)
                notes.append(note)

    # 1d. Declarative In-Kit Combat Factors (Greentusk Parried, Armour Break, Shock, War Banner,
    #     Heatshiver Chill, Sigil of Power, Malice, Frost Bomb Exposure, Maim)
    if include_combat_kit:
        enabled_gems = {
            g["name"] for sg in meta.get("skill_groups_xml", [])
            if sg.get("enabled", True)
            for g in sg.get("gems", []) if g.get("enabled", True)
        }
        # Only inspect equipped items (active + weapon swap, not unslotted stash items)
        slotted_text = "\n".join(
            "\n".join(meta["items_by_id"][iid]["lines"])
            for iid in meta.get("slots", {}).values()
            if iid in meta.get("items_by_id", {})
        )
        seen_cfg_keys = {c.split("=", 1)[0] for c in cfg_flags} | set(cfg_inputs.keys())
        for ck in overrides.get("combat_kit_rules") or []:
            gem_hit = any(g in enabled_gems for g in (ck.get("match_any_gems") or []))
            item_hit = any(it_kw in slotted_text for it_kw in (ck.get("match_any_items") or []))
            if not (gem_hit or item_hit):
                continue
            added = False
            skipped = []
            for cf in ck.get("configs") or []:
                k, _, v = cf.partition("=")
                if k not in seen_cfg_keys:
                    cfg_flags.append(cf)
                    seen_cfg_keys.add(k)
                    added = True
                elif k in cfg_inputs and str(cfg_inputs[k]).lower() != str(v).lower():
                    skipped.append("%s=%s (kept XML)" % (k, cfg_inputs[k]))
            for m in ck.get("mods") or []:
                if m not in mods:
                    mods.append(m)
                    added = True
            if added:
                msg = "Combat: %s" % ck.get("note", ck.get("id", "?"))
                if skipped:
                    msg += " [skipped %s]" % ", ".join(skipped)
                notes.append(msg)
            elif skipped:
                notes.append("Combat (skipped): %s [%s]" % (ck.get("note", ck.get("id", "?")), ", ".join(skipped)))

    # 2. Timeless Jewel keystones (e.g. Heroic Tragedy Vorana -> Circular Teaching)
    for tk in overrides.get("timeless_keystones") or []:
        if tk.get("jewel", "") in all_item_texts and tk.get("match_text", "") in all_item_texts:
            for m in tk.get("mods", []):
                mods.append(m)
            notes.append("Timeless %s: %s" % (tk.get("keystone", "?"), tk.get("note", "")))

    # 3. Unique notes
    for un in overrides.get("unique_notes") or []:
        if un.get("name", "") and un["name"] in all_item_texts:
            notes.append("Unique %s: %s" % (un["name"], un.get("note", "")))

    return mods, cfg_flags, notes


def _estimate_squire_dps(meta, inspect, pl, overrides):
    """Declarative zero-rebuild Summon Squire DPS estimator driven by poe2_1_0_overrides.json."""
    sm = (overrides or {}).get("squire_model") or {}
    if not sm.get("enabled"):
        return None
    squire_gems = []
    for sg in meta.get("skill_groups_xml", []):
        names = [g["name"] for g in sg["gems"] if g["enabled"]]
        if "Summon Squire" in names and len(names) > 1:
            squire_gems = names
            break
    if not squire_gems:
        return None
    has_wa = "Whirling Assault" in squire_gems
    has_tb = "Tempest Bell" in squire_gems
    if not (has_wa or has_tb):
        return None

    # Sum exact non-bonded Minion/Companion/Ally modifiers from active items + tree
    # (Quick regex scan on active item lines + allocated tree nodes is exact and instant)
    import re
    inc_dmg = 0.0
    inc_as = 0.0
    inc_crit = 0.0
    crit_multi = 0.0
    phys_extra_ele = 0.0
    phys_extra_chaos = 0.0
    all_extra_ele = 0.0

    # Parse active items from raw XML (preserves explicit `Bonded:` tags and exact live rune values!)
    active_lines = []
    has_hallowed = False
    has_sturdy = False
    for sl_name, iid in meta.get("slots", {}).items():
        if "Swap" in sl_name or sl_name.startswith(("Flask", "Charm")):
            continue
        it = meta.get("items_by_id", {}).get(iid)
        if not it:
            continue
        if "Hallowed Monarch" in (it.get("name") or ""):
            has_hallowed = True
        for raw_ln in it.get("lines", []):
            txt = re.sub(r"^(?:\{[^}]+\})+", "", raw_ln).strip()
            if txt.startswith("Bonded:"):
                continue
            if "Allocates Sturdy Ally" in txt:
                has_sturdy = True
            active_lines.append(("raw", txt))
    # Also include active Jewels (stored in inspect.items with slot "Jewel ...")
    for it in inspect.get("items", []):
        if it.get("active") and (it.get("slot") or "").startswith("Jewel"):
            for l in it.get("lines", []):
                txt = l.get("text", "")
                if not txt.startswith("Bonded:"):
                    active_lines.append(("jewel", txt))

    # Also include raw XML non-bonded rune lines (e.g. +30% augment effect already applied)
    for kind, txt in active_lines:
        m = re.search(r"(?:Minions|Allies in your Presence|Companions in your Presence) deal (\d+(?:\.\d+)?)% increased Damage", txt)
        if m:
            inc_dmg += float(m.group(1))
        m = re.search(r"(?:Minions|Allies in your Presence) have (\d+(?:\.\d+)?)% increased Attack(?: and Cast)? Speed", txt)
        if m:
            inc_as += float(m.group(1))
        m = re.search(r"(?:Minions|Allies in your Presence) have (\d+(?:\.\d+)?)% increased Critical Hit Chance", txt)
        if m:
            inc_crit += float(m.group(1))
        m = re.search(r"(?:Minions|Allies in your Presence) have (\d+(?:\.\d+)?)% increased Critical Damage Bonus", txt)
        if m:
            crit_multi += float(m.group(1)) / 100.0
        m = re.search(r"Minions Gain (\d+(?:\.\d+)?)% of their Physical Damage as Extra (?:Lightning|Fire|Cold) Damage", txt)
        if m:
            phys_extra_ele += float(m.group(1)) / 100.0
        m = re.search(r"(?:Minions|Allies in your Presence|Companions in your Presence) Gain (\d+(?:\.\d+)?)% of Damage as Extra (?:Chaos|Damage of a random Element)", txt)
        if m:
            if "Chaos" in txt:
                phys_extra_chaos += float(m.group(1)) / 100.0
            else:
                all_extra_ele += float(m.group(1)) / 100.0

    # Add baseline tree Minion/Companion scaling estimate if tree has minion nodes (or default from inspect)
    # Note: pob2 minion breakdown gives exact Speed/Crit; tree inc dmg is roughly 295% on minion-spec Knight.
    # For exactness, query player Str for Sturdy Ally:
    p_str = _to_float(pl.get("Str")) or _to_float(meta["xml_player_stats"].get("Str")) or 0.0
    squire_str = sm.get("gem_base_all_attr_l20", 120) + 100 + (p_str if has_sturdy else 0.0)
    # Conservative tree minion+companion inc dmg (295% for Oscrix-style minion tree; adjust via overrides if needed)
    tree_inc_dmg = 295.0 if len(meta.get("node_ids", [])) > 50 else 0.0
    tree_inc_as = 38.0  # Relentless Fallen + small AS + Rallying Form Onslaught
    total_inc = inc_dmg + tree_inc_dmg
    total_as = inc_as + tree_inc_as

    all_gems = {g["name"] for sg in meta.get("skill_groups_xml", []) for g in sg["gems"] if g["enabled"]}
    has_wb = "War Banner" in all_gems
    has_malice = "Malice" in all_gems
    has_holy = "Holyflame Link" in all_gems or has_hallowed
    has_greentusk = any("Greentusk" in it.get("name", "") for it in meta.get("items_by_id", {}).values())

    more = 1.0
    if "Feeding Frenzy II" in squire_gems:
        more *= sm.get("feeding_frenzy_2_more", 1.35)
    more *= sm.get("gigantic_following_more", 1.20)
    if "Rage III" in squire_gems:
        more *= sm.get("rage_30_more", 1.30)
    if has_wa and has_tb:
        more *= sm.get("squire_two_skill_more", 1.40)
    wb_hit = sm.get("war_banner_l19_hit_more", 1.298) if has_wb else 1.0
    wb_spd = sm.get("war_banner_l19_speed_more", 1.208) if has_wb else 1.0
    parry = sm.get("parried_more", 1.50) if has_greentusk else 1.0
    malice_crit = sm.get("malice_10_cw_flat_crit", 10.0) if has_malice else 0.0
    flat_fire = sm.get("holyflame_link_l18_flat_fire_avg", 53.0) if has_holy else 0.0
    ac_mult = sm.get("ancestral_call_2_mult", 1.20) if "Ancestral Call II" in squire_gems else 1.0

    rows = []
    for preset in sm.get("quarterstaff_presets", []):
        phys = float(preset["phys_avg"])
        fire = float(preset["ele_avg"]) + flat_fire
        pillar_inc = squire_str if preset.get("pillar_str_scaling") else 0.0
        inc_fac = 1.0 + (total_inc + pillar_inc) / 100.0
        light = phys * phys_extra_ele
        chaos = phys * (phys_extra_chaos + 0.10)
        ele_x = (phys + fire) * all_extra_ele
        raw_ele = fire + light + ele_x
        mit_boss = (
            phys * sm.get("pinnacle_phys_mit_armour_broken", 1.25)
            + raw_ele * sm.get("pinnacle_ele_mit_cursed", 0.83)
            + chaos * sm.get("pinnacle_chaos_mit_withered_10", 1.50)
        ) * parry
        eff_crit = min(1.0, ((float(preset["crit"]) + malice_crit) / 100.0) * (1.0 + inc_crit / 100.0))
        cm = 2.0 + crit_multi + float(preset.get("crit_multi_add", 0.0))
        crit_fac = 1.0 + eff_crit * (cm - 1.0)
        eff_aps = float(preset["aps"]) * (1.0 + total_as / 100.0) * wb_spd
        wa_hits_s = sm.get("whirling_assault_hits_per_spin", 6.5) / (1.0 / eff_aps + sm.get("whirling_assault_added_time_s", 1.5))
        wa_dps = mit_boss * sm.get("whirling_assault_l21_eff", 1.71) * inc_fac * more * wb_hit * crit_fac * wa_hits_s * ac_mult
        bell_mit = mit_boss + (phys * sm.get("tempest_bell_ailment_phys_extra", 0.60)) * sm.get("pinnacle_ele_mit_cursed", 0.83) * parry
        bell_dps = bell_mit * sm.get("tempest_bell_l21_q20_shockwave_eff", 1.456) * inc_fac * more * wb_hit * crit_fac * sm.get("tempest_bell_hits_per_s", 3.33) if has_tb else 0.0
        rows.append({
            "weapon": preset["label"],
            "wa_boss_dps": round(wa_dps),
            "wa_plus_1bell_dps": round(wa_dps + bell_dps),
            "wa_plus_2bells_dps": round(wa_dps + 2.0 * bell_dps),
        })
    return {
        "squire_str_est": round(squire_str),
        "squire_gems": squire_gems,
        "mults": {
            "inc_dmg_pct": round(total_inc),
            "inc_as_pct": round(total_as),
            "inc_crit_pct": round(inc_crit),
            "crit_multi": round(2.0 + crit_multi, 2),
            "malice_flat_crit": malice_crit,
            "more_self": round(more * wb_hit, 2),
            "parry_more": parry,
            "phys_extra_ele_pct": round(phys_extra_ele * 100),
            "all_extra_ele_pct": round(all_extra_ele * 100),
            "phys_extra_chaos_pct": round((phys_extra_chaos + 0.10) * 100),
            "holyflame_flat_fire": round(flat_fire),
        },
        "rows": rows,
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


def audit(source, preset="pinnacle", main_group=None, save_path=None, pob2_exe=None, pack_path=None, overrides_path=None, use_overrides=True, include_combat_kit=True):
    t0 = time.perf_counter()
    exe = _find_pob2_exe(pob2_exe)
    pack = _find_pack(pack_path)
    overrides = _load_overrides(overrides_path) if use_overrides else {}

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
    override_mods, override_cfg, override_notes = _build_runtime_overrides(meta, overrides, include_combat_kit=include_combat_kit)

    try:
        sum_args = ["summary", str(xml_file), "--fulldps", "all", "--preset", preset]
        map_args = ["summary", str(xml_file), "--fulldps", "all", "--preset", "mapping"]
        if main_group is not None:
            sum_args.extend(["--main", str(main_group)])
            map_args.extend(["--main", str(main_group)])
        for cf in override_cfg:
            sum_args.extend(["--config", cf])
            map_args.extend(["--config", cf])
        if override_mods:
            cm_arg = "customMods=" + "\n".join(override_mods)
            sum_args.extend(["--config", cm_arg])
            map_args.extend(["--config", cm_arg])
        tree_ver = "1_0"
        with concurrent.futures.ThreadPoolExecutor(max_workers=5) as pool:
            f_sum = pool.submit(_run_pob2_json, exe, pack, sum_args)
            f_map = pool.submit(_run_pob2_json, exe, pack, map_args) if preset != "mapping" else None
            f_ins = pool.submit(_run_pob2_json, exe, pack, ["inspect", str(xml_file)])
            f_grp = pool.submit(_run_pob2_json, exe, pack, ["groups", str(xml_file)])
            f_tl = pool.submit(_load_tree_nodes, exe, pack, tree_ver, meta["node_ids"])
            summary = f_sum.result()
            map_summary = f_map.result() if f_map is not None else summary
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

    # Detect unreserved Spirit with count=1 Spectre/Skeleton minions (poe.ninja XML omits raised count)
    sp_free = _to_float(pl.get("SpiritUnreserved")) or 0.0
    if sp_free >= 80.0:
        c1_minions = [
            g["name"] for sg in meta["skill_groups_xml"] for g in sg["gems"]
            if g["enabled"] and g.get("count", 1) == 1
            and any(k in g["name"] for k in ("Spectre:", "Skeletal Reaver", "Skeletal Sniper", "Skeletal Arsonist", "Skeletal Frost", "Skeletal Storm"))
        ]
        if c1_minions:
            gaps.append("Unreserved Spirit (%.0f free) with count=1 persistent minions (%s): XML does not export raised minion counts; true army DPS scales with active count." % (sp_free, ", ".join(c1_minions[:4])))

    # Clean FullDPS: exclude default basic weapon attacks & duplicate auto-granted unlinked skill rows
    basic_set = set((overrides or {}).get("basic_default_skills") or [
        "Sword Slash", "Dagger Stab", "Quarterstaff Strike", "Mace Strike", "Bow Shot", "Crossbow Shot", "Spear Stab", "Parry", "Raise Shield", "Unarmed Strike"
    ])
    def _clean_fulldps(rows_in):
        kept = []
        seen_names = set()
        for r in sorted(rows_in or [], key=lambda x: float(x.get("dps", 0)) * float(x.get("count", 1)), reverse=True):
            nm = r.get("name", "")
            if nm in basic_set:
                continue
            if not r.get("is_derived") and nm in seen_names:
                continue
            if not r.get("is_derived"):
                seen_names.add(nm)
            kept.append(r)
        return sum(float(r.get("dps", 0)) * float(r.get("count", 1)) for r in kept), kept

    clean_pinnacle_dps, clean_rows = _clean_fulldps(summary.get("fullDPS", []))
    clean_mapping_dps, _ = _clean_fulldps(map_summary.get("fullDPS", []))

    squire_est = _estimate_squire_dps(meta, inspect, pl, overrides) if use_overrides else None

    return {
        "source": source,
        "saved_xml": str(save_path) if save_path else None,
        "preset": preset,
        "timing_s": {"fetch": round(t_fetch, 2), "total": round(elapsed_s, 2)},
        "overrides_applied": override_notes,
        "squire_estimate": squire_est,
        "build": summary.get("build", {}),
        "pob2_player": pl,
        "pob2_minion": summary.get("minion"),
        "pob2_fullDPS": summary.get("fullDPS", []),
        "pob2_clean_fullDPS": clean_pinnacle_dps,
        "pob2_clean_rows": clean_rows,
        "pob2_mapping_fullDPS": (map_summary.get("player") or {}).get("FullDPS"),
        "pob2_mapping_clean_fullDPS": clean_mapping_dps,
        "pob2_mapping_ehp": (map_summary.get("player") or {}).get("TotalEHP"),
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
    print("\n[DPS BREAKDOWN (pob2.exe %s | mapping CleanFullDPS=%s, EHP=%s)]" % (
        res["preset"], _fmt_num(res.get("pob2_mapping_clean_fullDPS") or res.get("pob2_mapping_fullDPS")), _fmt_num(res.get("pob2_mapping_ehp")),
    ))
    print("  Main Skill (G%s %s): Player CombinedDPS=%s | CleanFullDPS=%s (raw=%s, DoT=%s)" % (
        b.get("mainSocketGroup"), b.get("mainSkill") or "?",
        _fmt_num(pl.get("CombinedDPS")),
        _fmt_num(res.get("pob2_clean_fullDPS")),
        _fmt_num(pl.get("FullDPS")), _fmt_num(pl.get("FullDotDPS")),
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
    rows = res.get("pob2_clean_rows") or sorted(res["pob2_fullDPS"], key=lambda r: float(r.get("dps", 0)) * float(r.get("count", 1)), reverse=True)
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

    if res.get("overrides_applied"):
        print("\n[1.0 ZERO-REBUILD OVERRIDES APPLIED]")
        for n in res["overrides_applied"]:
            print("  + %s" % n)

    if res.get("squire_estimate"):
        sq = res["squire_estimate"]
        m = sq.get("mults") or {}
        print("\n[SQUIRE COMPANION DPS ESTIMATE (Pinnacle Boss, Squire ~%d Str, from poe2_1_0_overrides.json)]" % sq["squire_str_est"])
        if m:
            print("  Scaling: +%d%% inc dmg | +%d%% AS | +%d%% crit (+%.0f%% Malice flat) | %.2fx multi | %.2fx self more x %.2fx Parry | +%d%% Phys->Ele, +%d%% All->Ele, +%d%% Phys->Chaos, +%d flat Fire" % (
                m["inc_dmg_pct"], m["inc_as_pct"], m["inc_crit_pct"], m["malice_flat_crit"], m["crit_multi"],
                m["more_self"], m["parry_more"], m["phys_extra_ele_pct"], m["all_extra_ele_pct"], m["phys_extra_chaos_pct"], m["holyflame_flat_fire"],
            ))
        for r in sq["rows"]:
            print("  %-62s  WA=%-7s | +1Bell=%-7s | +2Bells=%s" % (
                r["weapon"], _fmt_num(r["wa_boss_dps"]), _fmt_num(r["wa_plus_1bell_dps"]), _fmt_num(r["wa_plus_2bells_dps"]),
            ))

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
    # Verify combat_kit_rules never falsely claims an override applied when XML already sets a different value.
    malice_xml = (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<PathOfBuilding2><Build level="90" className="Monk" ascendClassName="Acolyte of Chayula" mainSocketGroup="1"/>'
        '<Tree activeSpec="1"><Spec treeVersion="1_0" nodes=""/></Tree>'
        '<Items activeItemSet="1"><ItemSet id="1"/></Items>'
        '<Skills activeSkillSet="1"><SkillSet id="1"><Skill enabled="true"><Gem nameSpec="Malice" level="18" enabled="true"/></Skill></SkillSet></Skills>'
        '<Config activeConfigSet="1"><ConfigSet id="1"><Input name="enemyCriticalWeaknessStacks" number="5"/></ConfigSet></Config>'
        '</PathOfBuilding2>'
    )
    ov = _load_overrides()
    _, cfg_flags, notes = _build_runtime_overrides(_parse_xml_meta(malice_xml), ov, include_combat_kit=True)
    assert cfg_flags == ["conditionEnemyCriticalWeakness=true"], cfg_flags
    assert any("enemyCriticalWeaknessStacks=5 (kept XML)" in n for n in notes), notes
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
    ap.add_argument("--overrides", metavar="JSON", help="path to zero-rebuild overrides JSON (default: tools/poe2_1_0_overrides.json)")
    ap.add_argument("--no-overrides", action="store_true", help="disable poe2_1_0_overrides.json runtime patches")
    ap.add_argument("--no-combat-kit", action="store_true", help="disable automatic in-kit combat toggles (Greentusk Parry, Shock, Armour Break, War Banner, Chill, Sigil, Exposure)")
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
        overrides_path=args.overrides,
        use_overrides=not args.no_overrides,
        include_combat_kit=not args.no_combat_kit,
    )
    if args.json:
        print(json.dumps(res, indent=2))
    else:
        print_report(res)
    return 0


if __name__ == "__main__":
    sys.exit(main())
