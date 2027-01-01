#!/usr/bin/env python3
"""Run every check CI runs, or the named ones. CI (.github/workflows/ci.yml) calls this script too.

    python tools/ci/check.py                 # everything
    python tools/ci/check.py clippy no-pack  # only these
    python tools/ci/check.py --list          # what each check runs

Everything runs even when an earlier command fails; the summary at the end names each failure, and
the exit code is 0 only when nothing failed. The `pack` check needs packs/poe2-1_0.pack: when it is
missing the script downloads the released one, and says NOT RUN when there is none.

One machine covers one OS. CI also runs `clippy` on Linux and Windows and the pack-free checks on
Linux, Windows and macOS. Needs a stable Rust toolchain with clippy and the wasm32-unknown-unknown
target, Node.js 20 or newer and, on Windows, Git for Windows.
"""
import os
import pathlib
import re
import shlex
import shutil
import subprocess
import sys
import time

ROOT = pathlib.Path(__file__).resolve().parents[2]
TARGET = pathlib.Path(os.environ.get("CARGO_TARGET_DIR") or ROOT / "target")
PACK = "packs/poe2-1_0.pack"
POB2 = str(TARGET / "release" / ("pob2.exe" if os.name == "nt" else "pob2"))
WASM = "--target wasm32-unknown-unknown"
WASM_CRATES = "-p pob2-data -p pob2-model -p pob2-mods -p pob2-tree -p pob2-calc -p pob2-sdk -p pob2-wasm"
BUILD_POB2 = "cargo build --release --locked -p pob2-cli --bin pob2".split()
BUILD_WASM = f"cargo build --release --locked {WASM} -p pob2-wasm".split()
NOT_RUN = "NOT RUN"


def bash():
    """Git's bash. On Windows a plain `bash` can be WSL's, which has neither this toolchain nor these paths."""
    if os.name != "nt":
        return "bash"
    git = shutil.which("git")
    for d in pathlib.Path(git).resolve().parents if git else []:
        if (d / "bin/bash.exe").is_file():
            return str(d / "bin/bash.exe")
    sys.exit("error: Git for Windows not found; the no-pack check needs its bash")


def tests(folder):
    return sorted(p.relative_to(ROOT).as_posix() for p in (ROOT / folder).glob("*.test.js"))


def checks():
    """`{name: (what it proves, commands)}`, in the order they run."""
    py = sys.executable
    wasm_test = "sdk/ts/test/wasm.test.js"
    return {
        "clippy": ("no compiler or clippy warnings", [
            "cargo clippy --workspace --all-targets --locked -- -D warnings".split()]),
        "wasm": ("the core crates build for WebAssembly", [
            f"cargo check --locked {WASM} {WASM_CRATES}".split(), BUILD_WASM]),
        "no-pack": ("Rust tests that need no Data Pack", [[bash(), "tools/ci/test-no-pack.sh"]]),
        "smoke": ("the pob2 binary starts", [BUILD_POB2, [POB2, "--version"]]),
        "node": ("TypeScript SDK and reference UI", [
            ["node", "--test", *(t for t in tests("sdk/ts/test") if t != wasm_test)],
            ["node", "--test", *tests("ui/test")],
            ["node", "ui/check.mjs"]]),
        "scripts": ("Python tools & structural gate (offline)", [
            [py, "tools/ci/check.py", "--selftest"],
            [py, "tools/ci/check_structure.py"],
            [py, "-m", "unittest", "tools/ci/test_check_structure.py"],
            [py, "tools/pob2-fetch.py", "--selftest"],
            [py, "tools/test_pob2_fetch.py"],
            [py, "tools/get-pack.py", "--selftest"]]),
        "pack": ("selftest, all Rust tests, wasm = native and PoB2 parity, with the Data Pack", [
            BUILD_POB2, [POB2, "--selftest"],
            "cargo test --workspace --release --locked --no-fail-fast".split(),
            BUILD_WASM, ["node", "--test", wasm_test],
            [*"cargo run --release --locked -p pob2-parity -- --phase 6 --corpus fixtures/corpus.json".split(),
             "--snapshots", "fixtures/snapshots", "--pack", PACK, "--out", str(TARGET / "phase6.parity.json")]]),
    }


def run(cmd):
    print(f"\n$ {shlex.join(cmd)}", flush=True)
    try:
        return subprocess.run(cmd, cwd=ROOT, env={**os.environ, "PYTHON": sys.executable}).returncode
    except FileNotFoundError:
        print(f"error: {cmd[0]} is not installed", file=sys.stderr, flush=True)
        return 127


def find_pack():
    """True when the pack is there or could be downloaded, NOT_RUN when no release has it."""
    if (ROOT / PACK).is_file():
        return True
    code = run([sys.executable, "tools/get-pack.py"])
    if code != 3:  # 3: the pinned release does not exist
        return code == 0
    if os.environ.get("GITHUB_ACTIONS"):
        print("::warning title=Pack tests did not run::The Data Pack pinned in tools/get-pack.py is not published, so "
              "the pack-backed tests and the oracle parity gate were skipped. See CONTRIBUTING.md, Releasing a pack.")
    return NOT_RUN


def check(name, commands):
    if name == "pack":
        found = find_pack()
        if found is not True:
            return found or "FAILED"
    codes = [run(cmd) for cmd in commands]
    failed = [f"{shlex.join(cmd)} (exit {code})" for cmd, code in zip(commands, codes) if code]
    return f"FAILED: {'; '.join(failed)}" if failed else "ok"


def selftest():
    """CI runs every check of this script and nothing else, and the guides name code that exists."""
    text = (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
    called = {n for args in re.findall(r"tools/ci/check\.py ([a-z -]+)", text) for n in args.split()}
    assert called == set(checks()), f"ci.yml and check.py differ: {sorted(called ^ set(checks()))}"
    other = [r for r in re.findall(r"^\s*(?:- )?run: *(\S.*)$", text, re.M) if "tools/ci/check.py" not in r]
    assert not other, f"ci.yml runs something this script does not: {other}"
    gone = []
    for doc in ("docs/ARCHITECTURE.md", "CONTRIBUTING.md", "AGENTS.md"):
        for path in re.findall(r"`(?:crates/)?(pob2-[a-z]+/(?:src|tests|data|gen|schemas)[\w./-]*)`", (ROOT / doc).read_text(encoding="utf-8")):
            if not (ROOT / "crates" / path).exists():
                gone.append(f"{doc}: crates/{path}")
    assert not gone, f"documented paths that do not exist: {gone}"
    print("check.py selftest: ok")


def main():
    args, table = sys.argv[1:], checks()
    if args == ["--selftest"]:
        return selftest()
    if args == ["--list"]:
        for name, (what, commands) in table.items():
            print(f"{name}: {what}", *(f"    {shlex.join(c)}" for c in commands), sep="\n")
        return 0
    if unknown := [a for a in args if a not in table]:
        sys.exit(f"error: unknown check {', '.join(unknown)}; choose from {', '.join(table)}\n{__doc__}")
    results = {}
    for name in args or table:
        start = time.monotonic()
        print(f"\n=== {name}: {table[name][0]}", flush=True)
        results[name] = f"{check(name, table[name][1])}  [{time.monotonic() - start:.0f} s]"
    print("\n=== summary", *(f"{n:8} {r}" for n, r in results.items()), sep="\n")
    if any(r.startswith(NOT_RUN) for r in results.values()):
        print(f"\nNot everything ran: {PACK} is missing. Build it with `cargo run --release -p pob2-ggpk -- build-pack`.")
    return int(any(r.startswith("FAILED") for r in results.values()))


if __name__ == "__main__":
    sys.exit(main())
