"""Extract template apply rules from PoB2 ConfigOptions.lua (single-NewMod-literal closures).

Usage:
    python3 tools/pack-exporter/gen_config_rules.py <ConfigOptions.lua> <fork_commit> <out.json>
    python3 tools/pack-exporter/gen_config_rules.py --selftest

The output (`packs/config-rules.json`) is a build artifact next to `parser-rules.json`: the
engine receives it as bytes (`ConfigSchema::with_rules_json`) and never reads PoB2 sources.
"""
import json
import re
import sys

OPTION_RE = re.compile(
    r'\{ var = "([^"]+)", type = "(\w+)"(.*?)apply = function\(val, modList, enemyModList(?:, build)?\)\s*(.*?)\s*end\s*\}',
    re.S,
)
LINE_RE = re.compile(
    r'^(modList|enemyModList):NewMod\("([^"]+)", "(FLAG|BASE|INC|MORE|OVERRIDE)", '
    r'(true|val|-?\d+(?:\.\d+)?|val ?[*/] ?-?\d+(?:\.\d+)?|-val), "Config"((?:, \{[^{}]*\})*)\)$'
)
TABLE_RE = re.compile(r'\{([^{}]*)\}')
# One level of numeric guard around NewMod lines: `if val < 4 then` ... `end`.
IF_RE = re.compile(r'^if val (<|<=|>|>=|==|~=) (-?\d+(?:\.\d+)?) then$')


# @spec CAP-10#6
def parse_scalar(s):
    """Lua scalar literal -> Python value."""
    s = s.strip()
    if s == 'true':
        return True
    if s == 'false':
        return False
    m = re.fullmatch(r'"([^"]*)"', s)
    if m:
        return m.group(1)
    if re.fullmatch(r'-?\d+(\.\d+)?', s):
        return float(s) if '.' in s else int(s)
    raise ValueError(s)


# @spec CAP-10#6
def parse_table(body):
    """Flat Lua table body `k = v, ...` -> dict."""
    out = {}
    for part in [p for p in body.split(',') if p.strip()]:
        k, v = part.split('=', 1)
        out[k.strip()] = parse_scalar(v)
    return out


# @spec CAP-10#6
def parse_value(s):
    """NewMod value expression -> rule value descriptor."""
    if s == 'true':
        return {"kind": "true"}
    if s == 'val':
        return {"kind": "val", "mul": 1}
    if s == '-val':
        return {"kind": "val", "mul": -1}
    m = re.fullmatch(r'val ?([*/]) ?(-?\d+(?:\.\d+)?)', s)
    if m:
        k = float(m.group(2))
        return {"kind": "val", "mul": k} if m.group(1) == '*' else {"kind": "val", "div": k}
    return {"kind": "num", "num": float(s)}


# @spec CAP-10#6
def extract(src):
    """Return (closure count, {var: {type, mods}}) for every fully template-able apply closure."""
    rules = {}
    total = 0
    for m in OPTION_RE.finditer(src):
        total += 1
        var, typ, _, body = m.groups()
        lines = [l.strip() for l in body.strip().split('\n') if l.strip()]
        mods = []
        ok = True
        when = None
        for l in lines:
            im = IF_RE.match(l)
            if im and when is None:
                when = {"op": im.group(1), "num": float(im.group(2))}
                continue
            if l == 'end' and when is not None:
                when = None
                continue
            lm = LINE_RE.match(l)
            if not lm:
                ok = False
                break
            target, name, kind, value, tags = lm.groups()
            try:
                tag_list = [parse_table(t) for t in TABLE_RE.findall(tags or '')]
            except ValueError:
                ok = False
                break
            mod = {"target": "enemy" if target == "enemyModList" else "player", "name": name,
                   "type": kind, "value": parse_value(value), "tags": tag_list}
            if when is not None:
                mod["when"] = dict(when)
            mods.append(mod)
        if when is not None:
            ok = False
        if ok and mods:
            rules[var] = {"type": typ, "mods": mods}
    return total, rules


# @spec CAP-10#6
def main(argv):
    """CLI entry: extract rules from a ConfigOptions.lua file into a JSON file."""
    if len(argv) == 2 and argv[1] == '--selftest':
        return selftest()
    if len(argv) != 4 or argv[1] in ('-h', '--help'):
        print(__doc__.strip())
        return 0 if len(argv) == 2 else 2
    with open(argv[1], encoding='utf-8') as f:
        total, rules = extract(f.read())
    doc = {"source": "Modules/ConfigOptions.lua", "fork_commit": argv[2], "closures": total, "rules": rules}
    with open(argv[3], 'w', encoding='utf-8') as f:
        json.dump(doc, f, indent=None, sort_keys=True, separators=(',', ':'))
    return 0


# @spec CAP-10#6
def test_extract_template_rules():
    """One templatable check option, one scaled count option, one non-template closure."""
    src = '''
	{ var = "conditionLowLife", type = "check", label = "Low Life?", apply = function(val, modList, enemyModList)
		modList:NewMod("Condition:LowLife", "FLAG", true, "Config")
	end },
	{ var = "multiplierX", type = "count", label = "X:", apply = function(val, modList, enemyModList)
		enemyModList:NewMod("Multiplier:X", "BASE", val / 2, "Config", { type = "Condition", var = "Effective" })
	end },
	{ var = "complex", type = "check", label = "C", apply = function(val, modList, enemyModList)
		if val then modList:NewMod("A", "FLAG", true, "Config") end
	end },
	{ var = "guarded", type = "count", label = "G", defaultState = 10, apply = function(val, modList, enemyModList)
		modList:NewMod("Multiplier:G", "BASE", val, "Config", { type = "Condition", var = "Combat" })
		if val < 4 then
			modList:NewMod("Condition:CritRecently", "FLAG", true, "Config", { type = "Condition", var = "Combat" })
		end
	end },
'''
    total, rules = extract(src)
    assert total == 4, total
    assert sorted(rules) == ["conditionLowLife", "guarded", "multiplierX"], sorted(rules)
    g = rules["guarded"]["mods"]
    assert "when" not in g[0] and g[1]["when"] == {"op": "<", "num": 4.0}, g
    low = rules["conditionLowLife"]["mods"][0]
    assert low == {"target": "player", "name": "Condition:LowLife", "type": "FLAG", "value": {"kind": "true"}, "tags": []}, low
    x = rules["multiplierX"]["mods"][0]
    assert x["target"] == "enemy" and x["value"] == {"kind": "val", "div": 2.0}, x
    assert x["tags"] == [{"type": "Condition", "var": "Effective"}], x
    assert parse_value("-val") == {"kind": "val", "mul": -1}
    assert parse_value("12.5") == {"kind": "num", "num": 12.5}
    assert parse_scalar('"Fire"') == "Fire" and parse_scalar("3") == 3 and parse_scalar("false") is False


# @spec CAP-10#6
def selftest():
    """Run the built-in checks; exit status 0 on success."""
    test_extract_template_rules()
    print("gen_config_rules selftest: 1/1 passed")
    return 0


if __name__ == '__main__':
    sys.exit(main(sys.argv))
