#!/usr/bin/env python3
"""Check that tools/ci/test-no-pack.sh knows every Rust test that opens a Data Pack.

`packs/` is not in git, so CI runs the tests twice: the pack-free set on every OS
(tools/ci/test-no-pack.sh) and the whole workspace on Linux with the downloaded 0.5 pack. A new
unit test that opens a pack has to be added to PACK_UNIT_TESTS, or the pack-free jobs fail with
`pack.not_found`. This script finds such tests in the source, following calls to helpers, and
fails when the script's lists and the source disagree in either direction:

  * a unit test opens a pack but is not in PACK_UNIT_TESTS, or an entry is stale;
  * a `--test` target of the script opens a pack (outside its own `--skip`s), or a target that
    opens none is missing from the script.

It also counts the tests that return early when packs/poe2-1_0.pack is missing: they pass without
checking anything wherever that pack is not installed, CI included.

Standard library only. Usage: python tools/ci/check_pack_tests.py [--selftest]
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "tools/ci/test-no-pack.sh"
# Comments, raw strings, strings and char literals, in the order they must be tried.
TOKEN = re.compile(r'//[^\n]*|/\*.*?\*/|b?r(#*)".*?"\1|b?"(?:\\.|[^"\\])*"|b?\'(?:\\.[^\']*|[^\\\'])\'', re.S)
ITEM = re.compile(r"\bfn\s+(\w+)|\b(?:static|const)\s+(?:mut\s+)?([A-Z]\w*)\s*:|\bmod\s+(\w+)\s*\{")
OPENS = re.compile(r"\bPack::open\b|\bfs::read\b|\bFile::open\b")
PACK_FILE = re.compile(r"packs/[^\"]*\.pack\b|poe2-\d_\d\.pack\b")
TEST_ATTR = re.compile(r"#\[test\]\s*(?:#\[[^\]]*\]\s*)*$")
RUNS_BINARY = "CARGO_BIN_EXE_"


def blank(text):
    return re.sub(r"[^\n]", " ", text)


def close_of(masked, start):
    """Index just past the bracket pair opening at `start`."""
    depth = 0
    for i in range(start, len(masked)):
        depth += (masked[i] in "{([") - (masked[i] in "})]")
        if depth == 0:
            return i + 1
    return len(masked)


class Item:
    def __init__(self, name, path, masked, code, is_test, in_tests):
        self.name, self.path, self.is_test, self.in_tests = name, path, is_test, in_tests
        self.words = set(re.findall(r"\w+", masked))
        opens = OPENS.search(code) and PACK_FILE.search(code)
        only_1_0 = opens and set(re.findall(r"poe2-(\d_\d)\.pack", code)) == {"1_0"}
        # "required": fails without the pack; "optional": returns early without the 1.0 pack.
        self.own = {"optional" if only_1_0 and self.words & {"is_file", "exists"} else "required"} if opens else set()
        if not opens and (PACK_FILE.search(code) or RUNS_BINARY in code):
            # Passes a pack path on, or runs `pob2`, which searches for one: may need the pack.
            self.own.add("maybe")


def parse(text, module=""):
    """Functions and statics of one Rust file, with their module path."""
    masked = TOKEN.sub(lambda m: blank(m[0]), text)
    code = TOKEN.sub(lambda m: blank(m[0]) if m[0].startswith("/") else m[0], text)
    mods, items = [], []
    for m in ITEM.finditer(masked):
        fn, static, mod = m.groups()
        if mod:
            brace = masked.index("{", m.start())
            cfg_test = bool(re.search(r"#\[cfg\(test\)\]\s*(?:#\[[^\]]*\]\s*)*(?:pub\s+)?$", masked[: m.start()]))
            mods.append((brace, close_of(masked, brace), mod, cfg_test))
            continue
        end = i = m.end()
        while i < len(masked) and masked[i] not in ("{;" if fn else ";"):
            i = close_of(masked, i) if masked[i] in "([{" else i + 1
        end = close_of(masked, i) if fn and masked[i : i + 1] == "{" else i
        inside = [x for x in mods if x[0] < m.start() < x[1]]
        path = "::".join([p for p in [module] if p] + [x[2] for x in inside] + [fn or static])
        is_test = bool(fn and TEST_ATTR.search(masked[: m.start()]))
        in_tests = any(x[3] for x in inside) or module.split("::")[-1] == "tests"
        items.append(Item(fn or static, path, masked[m.start() : end], code[m.start() : end], is_test, in_tests))
    return items


def reach(items):
    """What each item touches, itself or through the items it names: {path: set of marks}."""
    marks = {id(i): set(i.own) for i in items}
    by_name = {}
    for i in items:
        by_name.setdefault(i.name, []).append(i)
    changed = True
    while changed:
        changed = False
        for i in items:
            new = set().union(*(marks[id(j)] for w in i.words & by_name.keys() for j in by_name[w]))
            if not new <= marks[id(i)]:
                marks[id(i)] |= new
                changed = True
    return {i.path: marks[id(i)] for i in items if i.is_test}


def module_of(rel):
    parts = list(rel.with_suffix("").parts)
    if parts[0] == "bin" or parts[-1] in ("lib", "main", "mod"):
        parts = parts[:-1] if parts[0] != "bin" else []
    return "::".join(parts)


def scan():
    """`(unit tests, integration targets)`: `{path: marks}` and `{(crate, target): {test: marks}}`."""
    units, targets = {}, {}
    for crate in sorted((ROOT / "crates").iterdir()):
        for f in sorted(crate.glob("src/**/*.rs")):
            items = parse(f.read_text(encoding="utf-8"), module_of(f.relative_to(crate / "src")))
            # Only test code: production code that can read a pack is not a test's dependency.
            units.update(reach([i for i in items if i.in_tests]))
        shared = [i for f in sorted(crate.glob("tests/common/**/*.rs")) for i in parse(f.read_text(encoding="utf-8"), "common")]
        for f in sorted(crate.glob("tests/*.rs")):
            text = f.read_text(encoding="utf-8")
            targets[crate.name, f.stem] = reach(parse(text) + (shared if re.search(r"^mod common;", text, re.M) else []))
    return units, targets


def script_lists(text):
    """`(PACK_UNIT_TESTS, {(crate, target): skipped tests})` of the pack-free script."""
    listed = re.search(r"PACK_UNIT_TESTS=\(\n(.*?)\n\)", text, re.S)[1].split()
    targets = {}
    for line in re.findall(r"^cargo test .*$", text, re.M):
        crate = re.search(r" -p (\S+)", line)
        for t in re.findall(r" --test (\S+)", line):
            targets[crate[1], t] = set(re.findall(r" --skip (\S+)", line))
        # `cargo test -p X` with no target selection runs every target of the crate.
        if crate and " --test " not in line and " --lib" not in line:
            for f in (ROOT / "crates" / crate[1] / "tests").glob("*.rs"):
                targets[crate[1], f.stem] = set()
    return listed, targets


def problems(units, targets, listed, free):
    out = []
    needs = {t for t, m in units.items() if "required" in m}
    for t in sorted(needs - set(listed)):
        out.append(f"unit test {t} opens a pack: add it to PACK_UNIT_TESTS")
    for t in sorted(set(listed) - needs):
        out.append(f"PACK_UNIT_TESTS entry {t} " + ("opens no pack: remove it" if t in units else "matches no test: remove or rename it"))
    for t in sorted({t for t in listed if listed.count(t) > 1}):
        out.append(f"PACK_UNIT_TESTS lists {t} twice")
    for key, tests in sorted(targets.items()):
        name = f"-p {key[0]} --test {key[1]}"
        if key in free:
            bad = sorted(t for t, m in tests.items() if m & {"required", "optional"} and t not in free[key])
            if bad:
                out.append(f"{name} is in the pack-free set but opens a pack in {', '.join(bad)}")
        elif not any(tests.values()):
            out.append(f"{name} opens no pack: add it to the pack-free set")
    for key in sorted(free.keys() - targets.keys()):
        out.append(f"-p {key[0]} --test {key[1]} does not exist")
    return out


def selftest():
    src = '''
    fn prod() { Pack::open("packs/poe2-0_5.pack"); }
    #[cfg(test)]
    mod tests {
        static P: OnceLock<Pack> = OnceLock::new();
        fn helper() -> Pack { Pack::open(root().join("packs/poe2-0_5.pack")).unwrap() }
        fn v1() -> Option<Pack> { let p = root().join("packs/poe2-1_0.pack"); if !p.is_file() { return None; } Pack::open(p).ok() }
        fn nested() { helper() }
        #[test]
        fn direct() { std::fs::read("packs/poe2-0_5.pack").unwrap(); }
        #[test]
        #[should_panic]
        fn through_helpers() { let c = '"'; nested(); }
        #[test]
        fn optional() { let Some(p) = v1() else { return }; }
        #[test]
        fn free() { /* helper() */ let s = r#"helper() { "#; assert_eq!(parse("--pack packs/poe2-0_5.pack"), 1); }
    }'''
    got = reach([i for i in parse(src, "a::b") if i.in_tests])
    want = {"direct": {"required"}, "through_helpers": {"required"}, "optional": {"optional"}, "free": {"maybe"}}
    want = {f"a::b::tests::{k}": v for k, v in want.items()}
    assert got == want, got
    a, b = "a::b::tests::direct", "a::b::tests::through_helpers"
    assert problems(got, {}, [a, b], {}) == []
    assert len(problems(got, {}, [a], {})) == 1, "forgotten test"
    assert len(problems(got, {}, [a, b, "a::b::tests::free", "gone"], {})) == 2, "stale entries"
    pack, free = {("c", "x"): {"t": {"required"}}}, {("c", "x"): {"t": set()}}
    assert problems({}, pack, [], {}) == [] and problems({}, free, [], {("c", "x"): set()}) == []
    assert len(problems({}, pack, [], {("c", "x"): set()})) == 1 and len(problems({}, free, [], {})) == 1
    assert problems({}, pack, [], {("c", "x"): {"t"}}) == [], "--skip"
    print("check_pack_tests selftest: ok")


def main():
    if "--selftest" in sys.argv[1:]:
        return selftest()
    units, targets = scan()
    listed, free = script_lists(SCRIPT.read_text(encoding="utf-8"))
    bad = problems(units, targets, listed, free)
    for b in bad:
        print(f"error: {b} ({SCRIPT.relative_to(ROOT).as_posix()})", file=sys.stderr)
    every = [m for m in units.values()] + [m for t in targets.values() for m in t.values()]
    print(f"{len(every)} tests scanned: {len(listed)} pack-backed unit tests listed, {len(free)} pack-free integration targets")
    print(f"note: {sum('optional' in m and 'required' not in m for m in every)} tests check nothing unless packs/poe2-1_0.pack is installed (CI does not have it)")
    if bad:
        sys.exit(1)


if __name__ == "__main__":
    main()
