"""Extract declarative apply rules from the closures of PoB2 `Modules/ConfigOptions.lua`.

Usage:
    python3 tools/pack-exporter/gen_config_rules.py <ConfigOptions.lua> <fork_commit> <out.json> [<Global.lua>]
    python3 tools/pack-exporter/gen_config_rules.py --selftest

A closure becomes a rule when all it does is add mods whose names, values and guards are built from
the option's value: `if` chains on `val`, `m_min` / `m_max` clamps, linear arithmetic, comparisons,
string concatenation in a mod name, LIST payloads and `modLib.createMod`. Anything else (a closure
that touches the config tab, replaces mods or reads game data) stays without a rule and the engine
reports the option as unsupported.

`SkillType.<Name>` resolves through the `SkillType = { ... }` table of `Data/Global.lua` (default:
`../Data/Global.lua` beside ConfigOptions.lua). The output is a build artifact: the engine receives
it as bytes (`ConfigSchema::with_rules_json`) and never reads PoB2 sources.
"""
import json
import os
import re
import sys

OPTION_RE = re.compile(r'\{ var = "([^"]+)",[^\n]*?\btype = "(\w+)"')
APPLY_RE = re.compile(r'\bapply = function\(val,\s*modList\s*(?:,\s*enemyModList\s*)?(?:,\s*build\s*)?\)', re.I)
SKILL_TYPE_TABLE_RE = re.compile(r'^SkillType = \{(.*?)^\}', re.S | re.M)
SKILL_TYPE_ENTRY_RE = re.compile(r'^\s*(\w+) = (\d+),', re.M)
TOKEN_RE = re.compile(r'\s*(?:--[^\n]*|("(?:[^"\\]|\\.)*"|\'(?:[^\'\\]|\\.)*\')|(\d+(?:\.\d+)?)|([A-Za-z_]\w*)|(\.\.|==|~=|<=|>=|[-+*/<>=(){}\[\],.:#%]))')
NEGATED = {'<': '>=', '<=': '>', '>': '<=', '>=': '<', '==': '~=', '~=': '==', 'in': 'notIn', 'notIn': 'in'}


class Unsupported(Exception):
    """The closure does something a rule cannot express."""


class Val:
    """`clamp(val, lo, hi) * mul / div + add`."""

    def __init__(self, lo=None, hi=None, mul=1.0, div=1.0, add=0.0):
        self.lo, self.hi, self.mul, self.div, self.add = lo, hi, mul, div, add

    def scaled(self, mul=1.0, div=1.0):
        return Val(self.lo, self.hi, self.mul * mul, self.div * div, self.add * mul / div)

    def plus(self, n):
        return Val(self.lo, self.hi, self.mul, self.div, self.add + n)

    def clamped(self, n, upper):
        if self.mul / self.div <= 0:
            raise Unsupported('clamp of a decreasing value')
        bound = (n - self.add) * self.div / self.mul
        if upper:
            return Val(self.lo, bound if self.hi is None else min(self.hi, bound), self.mul, self.div, self.add)
        return Val(bound if self.lo is None else max(self.lo, bound), self.hi, self.mul, self.div, self.add)

    def rule(self):
        out = {'kind': 'val', 'mul': self.mul}
        for key, value, default in (('div', self.div, 1.0), ('add', self.add, 0.0), ('min', self.lo, None), ('max', self.hi, None)):
            if value != default:
                out[key] = value
        return out


class Text(list):
    """A string built around the option's value: literal parts and `Val`s."""


class Choice(list):
    """A local that starts at 0 and is set to a constant in some branches: `(conditions, value)`."""


class Created(dict):
    """The result of `modLib.createMod`."""


def tokenize(src):
    out, pos = [], 0
    while pos < len(src):
        m = TOKEN_RE.match(src, pos)
        if not m:
            if src[pos:].strip():
                raise Unsupported('token ' + src[pos:pos + 20])
            break
        pos = m.end()
        text, num, name, op = m.groups()
        if text is not None:
            out.append(('str', text[1:-1]))
        elif num is not None:
            out.append(('num', float(num)))
        elif name is not None:
            out.append(('name', name))
        elif op is not None:
            out.append(('op', op))
    return out


def negate(conds):
    if len(conds) != 1:
        raise Unsupported('negated conjunction')
    c = dict(conds[0])
    c['op'] = NEGATED[c['op']]
    return [c]


class Closure:
    """Interpreter of one apply closure body; `mods` holds the rule mods it adds."""

    def __init__(self, src, kind, skill_types):
        self.toks, self.i, self.kind, self.skill_types = tokenize(src), 0, kind, skill_types
        self.vars, self.mods = {'val': Val()}, []
        self.block([])

    def peek(self, n=0):
        return self.toks[self.i + n] if self.i + n < len(self.toks) else ('eof', None)

    def next(self):
        t = self.peek()
        self.i += 1
        return t

    def eat(self, value):
        if self.peek()[1] == value and self.peek()[0] != 'str':
            self.i += 1
            return True
        return False

    def expect(self, value):
        if not self.eat(value):
            raise Unsupported(f'expected {value}, got {self.peek()[1]}')

    def block(self, when, live=True):
        """Statements up to `end` / `else` / `elseif`; a branch that cannot run is skipped unread."""
        depth = 0
        while not live and self.peek()[0] != 'eof':
            word = self.peek()[1] if self.peek()[0] == 'name' else None
            if depth == 0 and word in ('end', 'else', 'elseif'):
                return
            depth += (word in ('if', 'function')) - (word == 'end')
            self.i += 1
        while True:
            tok = self.peek()
            if tok[0] != 'str' and tok[1] in ('end', 'else', 'elseif', None):
                return
            if self.eat('if'):
                self.branches(when)
            elif tok[0] == 'name' and tok[1] in ('modList', 'enemyModList'):
                self.i += 1
                self.expect(':')
                if self.next()[1] != 'NewMod':
                    raise Unsupported('mod list method')
                args = self.args()
                choice = args[2] if len(args) > 2 and isinstance(args[2], Choice) else [([], None)]
                for picked, constant in choice:
                    mod = self.mod(args if constant is None else args[:2] + [constant] + args[3:])
                    mod['target'] = 'enemy' if tok[1] == 'enemyModList' else 'player'
                    conds = when + picked + mod.pop('when', [])
                    if conds:
                        mod['when'] = conds
                    self.mods.append(mod)
            else:
                local = self.eat('local')
                name = self.next()
                if name[0] != 'name':
                    raise Unsupported('statement')
                self.expect('=')
                value = self.expr()
                if when and not local:
                    before = self.vars.get(name[1])
                    if not isinstance(value, float) or not (before == 0.0 or isinstance(before, Choice)):
                        raise Unsupported('conditional assignment')
                    value = Choice((before if isinstance(before, Choice) else []) + [(list(when), value)])
                self.vars[name[1]] = value

    def branches(self, when):
        """`if` ... `elseif` ... `else` ... `end`; every branch excludes the earlier ones."""
        excluded, live = [], True
        while True:
            cond = self.condition(self.expr())
            self.expect('then')
            taken = live and cond is not False
            self.block(when + excluded + (cond if isinstance(cond, list) else []), taken)
            if cond is True:
                live = False
            elif cond is not False and self.peek()[1] in ('else', 'elseif'):
                excluded = excluded + negate(cond)
            if self.eat('elseif'):
                continue
            if self.eat('else'):
                self.block(when + excluded, live)
            self.expect('end')
            return

    def condition(self, value):
        """An expression as a list of conditions that must all hold, or a constant."""
        if isinstance(value, Val):
            if self.kind != 'check':
                raise Unsupported('truth of a value')
            return True
        if isinstance(value, (bool, list)) and not isinstance(value, Text):
            return value
        raise Unsupported('condition')

    def expr(self):
        left = self.conjunction()
        while self.eat('or'):
            a, b = self.condition(left), self.condition(self.conjunction())
            if isinstance(a, bool) or isinstance(b, bool):
                left = (a if a else b) if isinstance(a, bool) else (b if b else a)
            elif len(a) == len(b) == 1 and a[0]['op'] == b[0]['op'] == 'in':
                left = [{'op': 'in', 'values': a[0]['values'] + b[0]['values']}]
            else:
                raise Unsupported('or')
        return left

    def conjunction(self):
        left = self.comparison()
        while self.eat('and'):
            a, b = self.condition(left), self.condition(self.comparison())
            if isinstance(a, bool):
                left = b if a else False
            elif isinstance(b, bool):
                left = a if b else False
            else:
                left = a + b
        return left

    def comparison(self):
        if self.eat('not'):
            value = self.condition(self.comparison())
            return (not value) if isinstance(value, bool) else negate(value)
        left = self.sum()
        op = self.peek()[1]
        if self.peek()[0] != 'op' or op not in ('<', '<=', '>', '>=', '==', '~='):
            return left
        self.i += 1
        right = self.sum()
        if isinstance(right, Val):
            left, right, op = right, left, {'<': '>', '<=': '>=', '>': '<', '>=': '<='}.get(op, op)
        if not isinstance(left, Val):
            if type(left) is type(right) and op in ('==', '~='):
                return (left == right) == (op == '==')
            raise Unsupported('comparison')
        if isinstance(right, bool):
            raise Unsupported('comparison with a boolean')
        if isinstance(right, float):
            cond = {'op': op, 'num': right}
            of = left.rule()
            if of != Val().rule():
                cond['of'] = of
            return [cond]
        if isinstance(right, str) and op in ('==', '~='):
            return [{'op': 'in' if op == '==' else 'notIn', 'values': [right]}]
        raise Unsupported('comparison')

    def sum(self):
        left = self.product()
        while self.peek()[0] == 'op' and self.peek()[1] in ('+', '-', '..'):
            op = self.next()[1]
            right = self.product()
            if op == '..':
                parts = [p for side in (left, right) for p in (side if isinstance(side, Text) else [side])]
                left = Text(parts)
            elif op == '-':
                left = self.add(left, self.scale(right, -1.0))
            else:
                left = self.add(left, right)
        return left

    def product(self):
        left = self.unary()
        while self.peek()[0] == 'op' and self.peek()[1] in ('*', '/'):
            op = self.next()[1]
            right = self.unary()
            if op == '/':
                if not isinstance(right, float):
                    raise Unsupported('division')
                left = left.scaled(div=right) if isinstance(left, Val) else self.scale(left, 1.0 / right)
            elif isinstance(left, float):
                left = self.scale(right, left)
            else:
                left = self.scale(left, right)
        return left

    @staticmethod
    def add(a, b):
        if isinstance(a, float) and isinstance(b, float):
            return a + b
        if isinstance(a, float):
            a, b = b, a
        if isinstance(a, Val) and isinstance(b, float):
            return a.plus(b)
        raise Unsupported('sum')

    @staticmethod
    def scale(a, k):
        if not isinstance(k, float):
            raise Unsupported('product')
        if isinstance(a, float):
            return a * k
        if isinstance(a, Val):
            return a.scaled(mul=k)
        raise Unsupported('product')

    def unary(self):
        if self.eat('-'):
            return self.scale(self.unary(), -1.0)
        kind, value = self.next()
        if kind in ('str', 'num'):
            return value
        if value == '(':
            inner = self.expr()
            self.expect(')')
            return inner
        if value == '{':
            return self.table()
        if kind != 'name':
            raise Unsupported(str(value))
        if value in ('true', 'false'):
            return value == 'true'
        if value in ('m_min', 'm_max'):
            a, b = self.args()
            if isinstance(a, float):
                a, b = b, a
            if not isinstance(a, Val) or not isinstance(b, float):
                raise Unsupported('clamp')
            return a.clamped(b, value == 'm_min')
        if value == 'type':
            self.args()
            return {'check': 'boolean', 'count': 'number', 'integer': 'number', 'countAllowZero': 'number', 'float': 'number'}.get(self.kind, 'string')
        if value == 'SkillType' and self.eat('.'):
            name = self.next()[1]
            if name not in (self.skill_types or {}):
                raise Unsupported('SkillType.' + str(name))
            return float(self.skill_types[name])
        if value == 'modLib' and self.eat('.') and self.eat('createMod'):
            return Created(self.mod(self.args()))
        if value in self.vars and self.peek()[1] not in ('.', '[', '('):
            return self.vars[value]
        raise Unsupported(value)

    def args(self):
        self.expect('(')
        out = []
        while not self.eat(')'):
            out.append(self.expr())
            if not self.eat(','):
                self.expect(')')
                break
        return out

    def table(self):
        fields, items = {}, []
        while not self.eat('}'):
            if self.peek()[0] == 'name' and self.peek(1) == ('op', '='):
                key = self.next()[1]
                self.i += 1
                fields[key] = self.expr()
            else:
                items.append(self.expr())
            if not self.eat(','):
                self.expect('}')
                break
        if fields and items:
            raise Unsupported('mixed table')
        return items if items else fields

    def mod(self, args):
        """`NewMod` / `createMod` arguments as a rule mod."""
        if len(args) < 3:
            raise Unsupported('mod arguments')
        name, kind, value = args[:3]
        source = args[3] if len(args) > 3 else None
        if source is not None and type(source) is not str:
            raise Unsupported('mod source')
        out = {'type': kind, 'tags': [plain(t) for t in args[4:]]}
        if any(not isinstance(t, dict) for t in out['tags']):
            raise Unsupported('mod flags')
        if source not in (None, 'Config'):
            out['source'] = source
        if isinstance(name, Text):
            if any(isinstance(p, Val) and p.rule() != Val().rule() for p in name):
                raise Unsupported('mod name')
            out['nameParts'] = [None if isinstance(p, Val) else p for p in name]
            name = ''
        out['name'] = name
        if isinstance(value, list) and value and isinstance(value[0], dict) and 'op' in value[0]:
            # A FLAG set to a comparison: a false flag is the same as none.
            out['when'], value = value, True
        out['value'] = self.value(value)
        return out

    def value(self, value):
        if value is True:
            return {'kind': 'true'}
        if isinstance(value, Val):
            return value.rule()
        if isinstance(value, float):
            return {'kind': 'num', 'num': value}
        if type(value) is str:
            return {'kind': 'str', 'str': value}
        if isinstance(value, dict) and not isinstance(value, Created):
            if len(value) == 1 and isinstance(value.get('mod'), Created):
                return {'kind': 'mod', 'mod': dict(value['mod'])}
            vals = {k: v for k, v in value.items() if isinstance(v, Val)}
            rules = [v.rule() for v in vals.values()]
            if any(r != rules[0] for r in rules):
                raise Unsupported('list payload')
            out = {'kind': 'list', 'table': plain({k: v for k, v in value.items() if k not in vals}), 'valFields': sorted(vals)}
            if rules and rules[0] != Val().rule():
                out['val'] = rules[0]
            return out
        raise Unsupported('mod value')


def plain(value):
    """A constant Lua value as JSON (whole numbers as integers)."""
    if isinstance(value, dict) and not isinstance(value, Created):
        return {k: plain(v) for k, v in value.items()}
    if isinstance(value, list) and not isinstance(value, Text):
        return [plain(v) for v in value]
    if isinstance(value, float):
        return int(value) if value.is_integer() else value
    if isinstance(value, (str, bool)):
        return value
    raise Unsupported('constant')


# @spec CAP-10#6
def parse_skill_types(src):
    """`SkillType = { Name = id, … }` of Data/Global.lua -> {name: id}."""
    m = SKILL_TYPE_TABLE_RE.search(src)
    if not m:
        raise ValueError("SkillType table not found")
    return {k: int(v) for k, v in SKILL_TYPE_ENTRY_RE.findall(m.group(1))}


def closures(src):
    """(var, type, closure body) of every option with an apply closure."""
    options = list(OPTION_RE.finditer(src))
    for m, after in zip(options, options[1:] + [None]):
        entry = src[m.start():after.start() if after else len(src)]
        apply = APPLY_RE.search(entry)
        if apply:
            yield m.group(1), m.group(2), entry[apply.end():]


# @spec CAP-10#6
def extract(src, skill_types=None):
    """Return ({var: {type, mods}}, {var: why it has no rule})."""
    rules, skipped = {}, {}
    for var, kind, body in closures(src):
        try:
            mods = Closure(body, kind, skill_types).mods
        except Unsupported as e:
            skipped[var] = str(e)
            continue
        if mods:
            rules[var] = {"type": kind, "mods": mods}
    return rules, skipped


# @spec CAP-10#6
def main(argv):
    """CLI entry: extract rules from a ConfigOptions.lua file into a JSON file."""
    if len(argv) == 2 and argv[1] == '--selftest':
        return selftest()
    if len(argv) not in (4, 5) or argv[1] in ('-h', '--help'):
        print(__doc__.strip())
        return 0 if len(argv) == 2 else 2
    global_lua = argv[4] if len(argv) == 5 else os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(argv[1]))), 'Data', 'Global.lua')
    with open(global_lua, encoding='utf-8') as f:
        skill_types = parse_skill_types(f.read())
    with open(argv[1], encoding='utf-8') as f:
        rules, skipped = extract(f.read(), skill_types)
    doc = {"source": "Modules/ConfigOptions.lua", "fork_commit": argv[2], "closures": len(rules) + len(skipped), "rules": rules}
    with open(argv[3], 'w', encoding='utf-8') as f:
        json.dump(doc, f, indent=None, sort_keys=True, separators=(',', ':'))
    print(f"{len(rules)} rules, {len(skipped)} closures without one")
    for var, why in skipped.items():
        print(f"  {var}: {why}")
    return 0


def option(var, kind, body):
    """One ConfigOptions entry for the self-test."""
    return f'\t{{ var = "{var}", type = "{kind}", label = "x", apply = function(val, modList, enemyModList)\n{body}\n\tend }},\n'


# @spec CAP-10#6, CAP-07#6.5
def selftest():
    """Run the built-in checks; exit status 0 on success."""
    types = parse_skill_types("SkillType = {\n\tAttack = 1,\n\tAppliesCurse = 69,\n}\n")
    assert types == {"Attack": 1, "AppliesCurse": 69}, types
    combat = '{ type = "Condition", var = "Combat" }'
    rules, skipped = extract(
        option("flag", "check", '\t\tmodList:NewMod("Condition:LowLife", "FLAG", true, "Config") -- end')
        + option("half", "count", f'enemyModList:NewMod("Multiplier:X", "BASE", val / 2, "Config", {combat})')
        + option("clamped", "count", 'enemyModList:NewMod("W", "BASE", m_max(m_min(val, 10), 0), "Withered")')
        + option("shifted", "count", 'modList:NewMod("Stage", "BASE", m_min(val - 1, 3), "Config")')
        + option("guarded", "count", 'if val < 4 then modList:NewMod("A", "FLAG", true, "Config") else modList:NewMod("B", "INC", -val * 6, "Config") end')
        + option("compared", "count", 'modList:NewMod("HaveTotem", "FLAG", 1 <= val, "Config")')
        + option("mode", "list", 'if val == "A" or val == "ALL" then modList:NewMod("IsA", "FLAG", true, "Config") elseif val ~= "NONE" then modList:NewMod("Is"..val.."Mode", "FLAG", true, "Config") end')
        + option("compat", "count", 'if type(val) == "boolean" then val = val and 1 or 0 end local v = m_max(0, val) if v > 0 then modList:NewMod("S", "BASE", v, "Config") end')
        + option("assigned", "list", 'local n = 0 if val == 1 then n = 3 elseif val == 2 then n = 1 end modList:NewMod("N", "BASE", n, "Config")')
        + '\t{ var = "twoArgs", type = "count", label = "x", apply = function(val, modList)\nmodList:NewMod("T", "BASE", val, "Config")\n\tend },\n'
        + option("payload", "count", 'modList:NewMod("SkillData", "LIST", { key = "dpsMultiplier", value = val }, "Config", { type = "SkillType", skillType = SkillType.AppliesCurse }, { type = "Condition", varList = { "Combat", "Y" } })')
        + option("wrapped", "check", 'modList:NewMod("MinionModifier", "LIST", { mod = modLib.createMod("Condition:FullLife", "FLAG", true, "Config") }, "Config")')
        + option("keystone", "check", 'modList:NewMod("Keystone", "LIST", "Iron Reflexes", "Config")')
        + option("tab", "list", "build.configTab.varControls['x']:SetPlaceholder(2, false)")
        + option("replaced", "count", 'enemyModList:ReplaceMod("A", "FLAG", true, "Config")')
        + option("unknownType", "check", 'modList:NewMod("A", "FLAG", true, "Config", { type = "SkillType", skillType = SkillType.Nope })'),
        types)
    assert sorted(skipped) == ["replaced", "tab", "unknownType"], skipped
    first = {var: r["mods"][0] for var, r in rules.items()}
    assert first["flag"] == {"target": "player", "name": "Condition:LowLife", "type": "FLAG", "value": {"kind": "true"}, "tags": []}, first["flag"]
    assert first["half"] == {"target": "enemy", "name": "Multiplier:X", "type": "BASE", "value": {"kind": "val", "mul": 1.0, "div": 2.0}, "tags": [{"type": "Condition", "var": "Combat"}]}
    assert first["clamped"]["value"] == {"kind": "val", "mul": 1.0, "min": 0.0, "max": 10.0} and first["clamped"]["source"] == "Withered"
    assert first["shifted"]["value"] == {"kind": "val", "mul": 1.0, "add": -1.0, "max": 4.0}, first["shifted"]
    guarded = rules["guarded"]["mods"]
    assert [m["when"] for m in guarded] == [[{"op": "<", "num": 4.0}], [{"op": ">=", "num": 4.0}]] and guarded[1]["value"]["mul"] == -6.0
    assigned = [(m["value"]["num"], m["when"][-1]) for m in rules["assigned"]["mods"]]
    assert assigned == [(3.0, {"op": "==", "num": 1.0}), (1.0, {"op": "==", "num": 2.0})], assigned
    assert first["twoArgs"]["name"] == "T"
    assert first["compared"]["when"] == [{"op": ">=", "num": 1.0}] and first["compared"]["value"] == {"kind": "true"}
    mode = rules["mode"]["mods"]
    assert mode[0]["when"] == [{"op": "in", "values": ["A", "ALL"]}]
    assert mode[1]["when"] == [{"op": "notIn", "values": ["A", "ALL"]}, {"op": "notIn", "values": ["NONE"]}] and mode[1]["nameParts"] == ["Is", None, "Mode"], mode
    assert first["compat"]["when"] == [{"op": ">", "num": 0.0, "of": {"kind": "val", "mul": 1.0, "min": 0.0}}], first["compat"]
    assert first["payload"]["value"] == {"kind": "list", "table": {"key": "dpsMultiplier"}, "valFields": ["value"]}
    assert first["payload"]["tags"] == [{"type": "SkillType", "skillType": 69}, {"type": "Condition", "varList": ["Combat", "Y"]}]
    assert first["wrapped"]["value"] == {"kind": "mod", "mod": {"name": "Condition:FullLife", "type": "FLAG", "value": {"kind": "true"}, "tags": []}}
    assert first["keystone"]["value"] == {"kind": "str", "str": "Iron Reflexes"}
    print("gen_config_rules selftest: passed")
    return 0


if __name__ == '__main__':
    sys.exit(main(sys.argv))
