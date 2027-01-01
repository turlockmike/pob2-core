#!/usr/bin/env python3
"""Programmatic structural, architectural, and hygiene quality gate for pob2-core.

Enforces the engineering contracts documented in CONTRIBUTING.md and AGENTS.md:
  1. File-size budgets (ratcheted -- legacy monoliths may ONLY shrink, never grow):
     - Production .rs files in crates/ (non-test lines): <= 800 lines
     - Test .rs files in crates/ (tests/, benches/, examples/, *_tests.rs): <= 1,000 lines
     - First-party .py files in tools/: <= 800 lines
     - First-party .js/.ts/.mjs files in sdk/ and ui/src/: <= 800 lines
  2. Function-size budgets (ratcheted):
     - Production Rust fn bodies in crates/: <= 120 lines
     - Production Python def bodies in tools/: <= 100 lines
  3. Allow / suppression discipline (ratcheted):
     - Zero new #[allow(clippy::too_many_arguments)] in production Rust code
     - Zero new undocumented production #[allow(...)] (must carry `// allow: <reason>`)
  4. Core Invariants (hard bans -- zero ratchet):
     - C1 Pure-Rust & WASM-safe core crates: zero std::fs (beyond Pack::open), std::net,
       std::process, or unsafe (beyond pob2-calc native worker_pool) in library code;
       #![forbid(unsafe_code)] required on zero-unsafe crates and wasm32 forbid on pob2-calc.
     - Core vs UI boundary: crates/pob2-* never reference apps/pob-redux or pob-redux.exe
       (outside the documented `pob2 ui --redux` launcher and divergence scanner).
     - Public-repo hygiene: zero personal Windows paths, LAN IPs, or session cookies
       in tracked source/docs.

Usage:
    python tools/ci/check_structure.py                 # Run all checks (exit 1 on violation)
    python tools/ci/check_structure.py --summary       # Print structural baseline & offenders
    python tools/ci/check_structure.py --tighten       # Ratchet down improved legacy entries
    python tools/ci/check_structure.py --init-ratchet  # Bootstrap structure-ratchet.json
"""

from __future__ import annotations

import argparse
import ast
import json
import pathlib
import re
import subprocess
import sys
from dataclasses import dataclass, field
from typing import Any

DEFAULT_REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
RATCHET_REL = pathlib.PurePosixPath("tools/ci/structure-ratchet.json")

MAX_PROD_RS_LINES = 800
MAX_TEST_RS_LINES = 1000
MAX_PY_FILE_LINES = 800
MAX_JS_TS_FILE_LINES = 800
MAX_PROD_RS_FN_LINES = 120
MAX_PROD_PY_FN_LINES = 100

C1_CORE_CRATES = (
    "pob2-data",
    "pob2-model",
    "pob2-mods",
    "pob2-tree",
    "pob2-calc",
    "pob2-encyclopedia",
    "pob2-sdk",
    "pob2-runtime",
)

FORBID_UNSAFE_CRATES = (
    "pob2-data",
    "pob2-model",
    "pob2-mods",
    "pob2-tree",
    "pob2-encyclopedia",
    "pob2-sdk",
    "pob2-runtime",
    "pob2-ggpk",
    "pob2-pack",
    "pob2-parity",
)

WASM_FORBID_UNSAFE_CRATES = ("pob2-calc",)

# Explicit, documented narrow exceptions for C1 / UI launcher hooks.
ALLOWED_STD_FS_FILES = frozenset({"crates/pob2-data/src/pack.rs"})
ALLOWED_UNSAFE_CORE_FILES = frozenset({"crates/pob2-calc/src/sweep/mod.rs"})
ALLOWED_REDUX_REF_FILES = frozenset({
    "crates/pob2-cli/src/cli/io_cmd.rs",
    "crates/pob2-parity/src/divergences.rs",
})

EXCLUDED_DIRS = frozenset({
    "vendor",
    "target",
    "node_modules",
    "__pycache__",
    ".git",
})

BINARY_EXTENSIONS = frozenset({
    ".png", ".jpg", ".jpeg", ".gif", ".ico", ".webp",
    ".wasm", ".pack", ".zip", ".gz", ".tar", ".7z",
    ".ttf", ".otf", ".woff", ".woff2", ".pdf", ".exe", ".dll", ".so", ".dylib",
})

FN_SIG_RE = re.compile(
    r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:const\s+)?(?:async\s+)?(?:unsafe\s+)?fn\s+([A-Za-z_][A-Za-z0-9_]*)\b"
)
ALLOW_ATTR_RE = re.compile(r"^\s*#!?\[allow\(([^)]+)\)\]")
CFG_TEST_RE = re.compile(r"^\s*#\[cfg\(test\)\]")
C1_STD_IO_RE = re.compile(r"\bstd::(fs|net|process)\b")
UNSAFE_KW_RE = re.compile(r"\bunsafe\b")
REDUX_REF_RE = re.compile(r"apps/pob-redux|pob-redux\.exe")

# Constructed without literal banned tokens so this file passes its own hygiene scan.
HYGIENE_PATTERNS: tuple[tuple[str, re.Pattern[str]], ...] = (
    ("personal_user_path", re.compile(r"C:(?:\\|/)Users(?:\\|/)" + r"micha\b", re.IGNORECASE)),
    ("personal_workspace_path", re.compile(r"C:(?:\\|/)" + r"workspace\b", re.IGNORECASE)),
    ("lan_ip", re.compile(r"\b192\." + r"168\.\d+\.\d+\b")),
    ("session_cookie", re.compile(r"\bPOE" + r"SESSID\b", re.IGNORECASE)),
)


@dataclass
class RustFileMetrics:
    rel_path: str
    crate: str
    is_test_file: bool
    is_bin_file: bool
    total_lines: int
    prod_lines: int
    long_fns: dict[str, int] = field(default_factory=dict)
    too_many_args_allows: int = 0
    undocumented_allows: int = 0
    invariant_violations: list[str] = field(default_factory=list)


@dataclass
class PyFileMetrics:
    rel_path: str
    is_test_file: bool
    total_lines: int
    long_fns: dict[str, int] = field(default_factory=dict)


@dataclass
class JsTsFileMetrics:
    rel_path: str
    total_lines: int


def strip_rust_comments_and_strings(line: str, in_block_comment: bool) -> tuple[str, bool]:
    """Strip Rust comments and string/char literals for brace and keyword scanning."""
    out: list[str] = []
    i = 0
    n = len(line)
    in_str = False
    while i < n:
        ch = line[i]
        nxt = line[i + 1] if i + 1 < n else ""
        if in_block_comment:
            if ch == "*" and nxt == "/":
                in_block_comment = False
                i += 2
            else:
                i += 1
            continue
        if in_str:
            if ch == "\\":
                i += 2
                continue
            if ch == '"':
                in_str = False
            i += 1
            continue
        if ch == "/" and nxt == "/":
            break
        if ch == "/" and nxt == "*":
            in_block_comment = True
            i += 2
            continue
        if ch == '"':
            in_str = True
            i += 1
            continue
        if ch == "'":
            if i + 2 < n and nxt == "\\":
                end = line.find("'", i + 2)
                if end != -1 and end - i <= 8:
                    i = end + 1
                    continue
            elif i + 2 < n and line[i + 2] == "'":
                i += 3
                continue
        out.append(ch)
        i += 1
    return "".join(out), in_block_comment


def is_rust_test_path(rel_path: str) -> bool:
    parts = pathlib.PurePosixPath(rel_path).parts
    if "tests" in parts or "benches" in parts or "examples" in parts:
        return True
    name = parts[-1] if parts else ""
    return name == "tests.rs" or name.endswith("_tests.rs")


def is_rust_bin_path(rel_path: str) -> bool:
    parts = pathlib.PurePosixPath(rel_path).parts
    return "bin" in parts or (parts[-1] == "main.rs" if parts else False)


def is_py_test_path(rel_path: str) -> bool:
    name = pathlib.PurePosixPath(rel_path).name
    return name.startswith("test_") or name.endswith("_test.py")


def split_rust_prod_lines(lines: list[str]) -> list[tuple[int, str]]:
    """Return `(1-based line_no, raw_line)` for non-`#[cfg(test)]` Rust code."""
    prod: list[tuple[int, str]] = []
    in_block_comment = False
    skip_cfg_test = False
    cfg_brace_depth = 0
    cfg_seen_brace = False
    pending_cfg_test = False

    for idx, raw in enumerate(lines, start=1):
        code, in_block_comment = strip_rust_comments_and_strings(raw, in_block_comment)
        opens = code.count("{")
        closes = code.count("}")

        if skip_cfg_test:
            cfg_brace_depth += opens - closes
            if opens > 0:
                cfg_seen_brace = True
            if cfg_seen_brace and cfg_brace_depth <= 0:
                skip_cfg_test = False
                cfg_brace_depth = 0
                cfg_seen_brace = False
            elif not cfg_seen_brace and ";" in code:
                skip_cfg_test = False
            continue

        if CFG_TEST_RE.match(raw):
            pending_cfg_test = True
            if opens > 0:
                skip_cfg_test = True
                pending_cfg_test = False
                cfg_seen_brace = True
                cfg_brace_depth = opens - closes
                if cfg_brace_depth <= 0:
                    skip_cfg_test = False
            elif ";" in code:
                pending_cfg_test = False
            continue

        if pending_cfg_test:
            stripped = code.strip()
            if not stripped or stripped.startswith("#["):
                continue
            pending_cfg_test = False
            if opens > 0:
                skip_cfg_test = True
                cfg_seen_brace = True
                cfg_brace_depth = opens - closes
                if cfg_brace_depth <= 0:
                    skip_cfg_test = False
                continue
            if ";" in code:
                continue
            skip_cfg_test = True
            cfg_seen_brace = False
            cfg_brace_depth = 0
            continue

        prod.append((idx, raw))

    return prod


def _check_rust_line_invariants(
    rel: str,
    crate: str,
    is_bin: bool,
    line_no: int,
    raw: str,
    code: str,
    violations: list[str],
) -> None:
    """Enforce C1 pure-core invariants and Core-vs-UI boundary on one production line."""
    if crate in C1_CORE_CRATES and not is_bin:
        m_io = C1_STD_IO_RE.search(code)
        if m_io:
            mod = m_io.group(1)
            if not (mod == "fs" and rel in ALLOWED_STD_FS_FILES):
                violations.append(
                    f"C1 PURE CORE: {rel}:{line_no}: forbidden `std::{mod}` in `{crate}` -> {raw.strip()}"
                )
        if UNSAFE_KW_RE.search(code) and rel not in ALLOWED_UNSAFE_CORE_FILES:
            if "forbid(unsafe_code)" not in raw:
                violations.append(
                    f"C1 NO UNSAFE: {rel}:{line_no}: forbidden `unsafe` in `{crate}` -> {raw.strip()}"
                )

    if rel not in ALLOWED_REDUX_REF_FILES and REDUX_REF_RE.search(raw):
        if not raw.lstrip().startswith("//"):
            violations.append(
                f"CORE/UI BOUNDARY: {rel}:{line_no}: crates/ must not reference apps/pob-redux -> {raw.strip()}"
            )


def analyze_rust_file(path: pathlib.Path, repo_root: pathlib.Path) -> RustFileMetrics:
    crates_dir = repo_root / "crates"
    rel = path.relative_to(repo_root).as_posix()
    parts = path.relative_to(crates_dir).parts
    crate = parts[0] if parts else ""
    test_file = is_rust_test_path(rel)
    bin_file = is_rust_bin_path(rel)
    lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
    metrics = RustFileMetrics(
        rel_path=rel,
        crate=crate,
        is_test_file=test_file,
        is_bin_file=bin_file,
        total_lines=len(lines),
        prod_lines=0 if test_file else len(lines),
    )
    if test_file:
        return metrics

    prod_lines = split_rust_prod_lines(lines)
    metrics.prod_lines = len(prod_lines)

    in_block_comment = False
    brace_depth = 0
    pending_fn: tuple[str, int, int] | None = None
    active_fn: tuple[str, int, int] | None = None
    fn_name_counts: dict[str, int] = {}
    prev_line_raw = ""

    for line_no, raw in prod_lines:
        code, in_block_comment = strip_rust_comments_and_strings(raw, in_block_comment)
        _check_rust_line_invariants(rel, crate, bin_file, line_no, raw, code, metrics.invariant_violations)

        m_allow = ALLOW_ATTR_RE.match(raw)
        if m_allow:
            inner = m_allow.group(1)
            if "too_many_arguments" in inner:
                metrics.too_many_args_allows += 1
            if "// allow:" not in raw.lower() and "// allow:" not in prev_line_raw.lower():
                metrics.undocumented_allows += 1

        opens = code.count("{")
        closes = code.count("}")

        if active_fn is None:
            if pending_fn is None and brace_depth <= 1:
                m_fn = FN_SIG_RE.match(code)
                if m_fn:
                    fn_name = m_fn.group(1)
                    if opens > 0:
                        if brace_depth + opens - closes > brace_depth:
                            active_fn = (fn_name, line_no, brace_depth)
                    elif ";" not in code:
                        pending_fn = (fn_name, line_no, brace_depth)
            elif pending_fn is not None:
                if opens > 0:
                    fn_name, start_ln, target_d = pending_fn
                    pending_fn = None
                    if brace_depth + opens - closes > target_d:
                        active_fn = (fn_name, start_ln, target_d)
                elif ";" in code:
                    pending_fn = None

        brace_depth += opens - closes

        if active_fn is not None:
            fn_name, start_ln, exit_d = active_fn
            if brace_depth <= exit_d:
                length = line_no - start_ln + 1
                if length > MAX_PROD_RS_FN_LINES:
                    fn_name_counts[fn_name] = fn_name_counts.get(fn_name, 0) + 1
                    key = fn_name if fn_name_counts[fn_name] == 1 else f"{fn_name}#{fn_name_counts[fn_name]}"
                    metrics.long_fns[key] = max(metrics.long_fns.get(key, 0), length)
                active_fn = None

        prev_line_raw = raw

    return metrics


def analyze_python_file(path: pathlib.Path, repo_root: pathlib.Path) -> PyFileMetrics:
    rel = path.relative_to(repo_root).as_posix()
    text = path.read_text(encoding="utf-8", errors="replace")
    lines = text.splitlines()
    test_file = is_py_test_path(rel)
    metrics = PyFileMetrics(rel_path=rel, is_test_file=test_file, total_lines=len(lines))
    if test_file:
        return metrics

    try:
        tree = ast.parse(text, filename=rel)
    except SyntaxError:
        return metrics

    fn_counts: dict[str, int] = {}

    def visit_body(nodes: list[ast.stmt], prefix: str = "") -> None:
        for node in nodes:
            if isinstance(node, ast.ClassDef):
                visit_body(node.body, f"{prefix}{node.name}.")
            elif isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
                end_ln = getattr(node, "end_lineno", node.lineno) or node.lineno
                length = end_ln - node.lineno + 1
                if length > MAX_PROD_PY_FN_LINES:
                    qname = f"{prefix}{node.name}"
                    fn_counts[qname] = fn_counts.get(qname, 0) + 1
                    key = qname if fn_counts[qname] == 1 else f"{qname}#{fn_counts[qname]}"
                    metrics.long_fns[key] = max(metrics.long_fns.get(key, 0), length)

    visit_body(tree.body)
    return metrics


def iter_first_party_files(base_dir: pathlib.Path, suffixes: tuple[str, ...]) -> list[pathlib.Path]:
    if not base_dir.exists():
        return []
    out: list[pathlib.Path] = []
    for path in sorted(base_dir.rglob("*")):
        if not path.is_file() or path.suffix not in suffixes:
            continue
        if any(part in EXCLUDED_DIRS for part in path.relative_to(base_dir).parts):
            continue
        out.append(path)
    return out


def check_forbid_unsafe(repo_root: pathlib.Path) -> list[str]:
    errors: list[str] = []
    crates_dir = repo_root / "crates"
    if not crates_dir.exists():
        return errors

    for crate in FORBID_UNSAFE_CRATES:
        crate_dir = crates_dir / crate
        if not crate_dir.exists():
            continue
        lib_rs = crate_dir / "src" / "lib.rs"
        if not lib_rs.exists():
            errors.append(f"C1 FORBID UNSAFE: missing {lib_rs.relative_to(repo_root).as_posix()}")
            continue
        if "#![forbid(unsafe_code)]" not in lib_rs.read_text(encoding="utf-8", errors="replace"):
            errors.append(
                f"C1 FORBID UNSAFE: {lib_rs.relative_to(repo_root).as_posix()} must declare `#![forbid(unsafe_code)]`"
            )

    for crate in WASM_FORBID_UNSAFE_CRATES:
        crate_dir = crates_dir / crate
        if not crate_dir.exists():
            continue
        lib_rs = crate_dir / "src" / "lib.rs"
        if not lib_rs.exists():
            errors.append(f"C1 FORBID UNSAFE: missing {lib_rs.relative_to(repo_root).as_posix()}")
            continue
        txt = lib_rs.read_text(encoding="utf-8", errors="replace")
        if '#![cfg_attr(target_arch = "wasm32", forbid(unsafe_code))]' not in txt and "#![forbid(unsafe_code)]" not in txt:
            errors.append(
                f"C1 FORBID UNSAFE: {lib_rs.relative_to(repo_root).as_posix()} must forbid unsafe_code on wasm32"
            )
    return errors


def list_hygiene_files(repo_root: pathlib.Path) -> list[pathlib.Path]:
    if (repo_root / ".git").exists():
        try:
            out = subprocess.check_output(
                ["git", "-C", str(repo_root), "ls-files"],
                text=True,
                stderr=subprocess.DEVNULL,
            )
            paths = []
            for rel in out.splitlines():
                if not rel or rel.startswith("vendor/") or "/paraglide/" in rel:
                    continue
                p = repo_root / rel
                if p.is_file() and p.suffix.lower() not in BINARY_EXTENSIONS:
                    paths.append(p)
            return sorted(paths)
        except (OSError, subprocess.CalledProcessError):
            pass

    paths = []
    for p in sorted(repo_root.rglob("*")):
        if not p.is_file() or p.suffix.lower() in BINARY_EXTENSIONS:
            continue
        parts = p.relative_to(repo_root).parts
        if any(part in EXCLUDED_DIRS for part in parts) or "paraglide" in parts:
            continue
        paths.append(p)
    return paths


def check_public_hygiene(repo_root: pathlib.Path) -> list[str]:
    errors: list[str] = []
    for path in list_hygiene_files(repo_root):
        rel = path.relative_to(repo_root).as_posix()
        text = path.read_text(encoding="utf-8", errors="replace")
        for line_no, raw in enumerate(text.splitlines(), start=1):
            for kind, pat in HYGIENE_PATTERNS:
                if pat.search(raw):
                    errors.append(f"PUBLIC HYGIENE ({kind}): {rel}:{line_no}: {raw.strip()[:120]}")
    return errors


def collect_metrics(
    repo_root: pathlib.Path,
) -> tuple[list[RustFileMetrics], list[PyFileMetrics], list[JsTsFileMetrics]]:
    crates_dir = repo_root / "crates"
    rs_files = iter_first_party_files(crates_dir, (".rs",))
    rs_metrics = [analyze_rust_file(p, repo_root) for p in rs_files]

    py_files = iter_first_party_files(repo_root / "tools", (".py",))
    py_metrics = [analyze_python_file(p, repo_root) for p in py_files]

    js_ts_files = (
        iter_first_party_files(repo_root / "sdk", (".js", ".ts", ".mjs"))
        + iter_first_party_files(repo_root / "ui" / "src", (".js", ".ts", ".mjs"))
    )
    js_ts_metrics = [
        JsTsFileMetrics(
            rel_path=p.relative_to(repo_root).as_posix(),
            total_lines=len(p.read_text(encoding="utf-8", errors="replace").splitlines()),
        )
        for p in sorted(js_ts_files)
    ]
    return rs_metrics, py_metrics, js_ts_metrics


def build_ratchet(
    rs_metrics: list[RustFileMetrics],
    py_metrics: list[PyFileMetrics],
    js_ts_metrics: list[JsTsFileMetrics],
) -> dict[str, Any]:
    prod_rs: dict[str, int] = {}
    test_rs: dict[str, int] = {}
    long_rs_fns: dict[str, dict[str, int]] = {}
    too_many_args: dict[str, int] = {}
    undoc_allows: dict[str, int] = {}

    for m in sorted(rs_metrics, key=lambda x: x.rel_path):
        if m.is_test_file:
            if m.total_lines > MAX_TEST_RS_LINES:
                test_rs[m.rel_path] = m.total_lines
        else:
            if m.prod_lines > MAX_PROD_RS_LINES:
                prod_rs[m.rel_path] = m.prod_lines
            if m.long_fns:
                long_rs_fns[m.rel_path] = dict(sorted(m.long_fns.items()))
            if m.too_many_args_allows > 0:
                too_many_args[m.rel_path] = m.too_many_args_allows
            if m.undocumented_allows > 0:
                undoc_allows[m.rel_path] = m.undocumented_allows

    py_files: dict[str, int] = {}
    long_py_fns: dict[str, dict[str, int]] = {}
    for m in sorted(py_metrics, key=lambda x: x.rel_path):
        if m.total_lines > MAX_PY_FILE_LINES:
            py_files[m.rel_path] = m.total_lines
        if m.long_fns:
            long_py_fns[m.rel_path] = dict(sorted(m.long_fns.items()))

    js_ts_files = {
        m.rel_path: m.total_lines
        for m in sorted(js_ts_metrics, key=lambda x: x.rel_path)
        if m.total_lines > MAX_JS_TS_FILE_LINES
    }

    return {
        "schema_version": 1,
        "budgets": {
            "max_prod_rs_lines": MAX_PROD_RS_LINES,
            "max_test_rs_lines": MAX_TEST_RS_LINES,
            "max_py_file_lines": MAX_PY_FILE_LINES,
            "max_js_ts_file_lines": MAX_JS_TS_FILE_LINES,
            "max_prod_rs_fn_lines": MAX_PROD_RS_FN_LINES,
            "max_prod_py_fn_lines": MAX_PROD_PY_FN_LINES,
        },
        "legacy_prod_rs_lines": prod_rs,
        "legacy_test_rs_lines": test_rs,
        "legacy_py_file_lines": py_files,
        "legacy_js_ts_file_lines": js_ts_files,
        "legacy_long_rs_fns": long_rs_fns,
        "legacy_long_py_fns": long_py_fns,
        "legacy_too_many_arguments_allows": too_many_args,
        "legacy_undocumented_allows": undoc_allows,
    }


def tighten_ratchet(existing: dict[str, Any], current: dict[str, Any]) -> dict[str, Any]:
    """Never raise a cap; only shrink or remove resolved legacy entries."""
    out = dict(current)

    def min_map(old_m: dict[str, int], cur_m: dict[str, int]) -> dict[str, int]:
        return dict(sorted((k, min(old_m[k], v) if k in old_m else v) for k, v in cur_m.items()))

    for key in (
        "legacy_prod_rs_lines",
        "legacy_test_rs_lines",
        "legacy_py_file_lines",
        "legacy_js_ts_file_lines",
        "legacy_too_many_arguments_allows",
        "legacy_undocumented_allows",
    ):
        out[key] = min_map(existing.get(key, {}), current[key])

    for key in ("legacy_long_rs_fns", "legacy_long_py_fns"):
        old_nested: dict[str, dict[str, int]] = existing.get(key, {})
        cur_nested: dict[str, dict[str, int]] = current[key]
        out[key] = dict(sorted((rel, min_map(old_nested.get(rel, {}), fns)) for rel, fns in cur_nested.items()))
    return out


def verify_against_ratchet(
    repo_root: pathlib.Path,
    rs_metrics: list[RustFileMetrics],
    py_metrics: list[PyFileMetrics],
    js_ts_metrics: list[JsTsFileMetrics],
    ratchet: dict[str, Any],
) -> tuple[list[str], list[str]]:
    errors: list[str] = []
    notes: list[str] = []

    errors.extend(check_forbid_unsafe(repo_root))
    errors.extend(check_public_hygiene(repo_root))

    prod_caps: dict[str, int] = ratchet.get("legacy_prod_rs_lines", {})
    test_caps: dict[str, int] = ratchet.get("legacy_test_rs_lines", {})
    py_caps: dict[str, int] = ratchet.get("legacy_py_file_lines", {})
    js_caps: dict[str, int] = ratchet.get("legacy_js_ts_file_lines", {})
    rs_fn_caps: dict[str, dict[str, int]] = ratchet.get("legacy_long_rs_fns", {})
    py_fn_caps: dict[str, dict[str, int]] = ratchet.get("legacy_long_py_fns", {})
    tma_caps: dict[str, int] = ratchet.get("legacy_too_many_arguments_allows", {})
    allow_caps: dict[str, int] = ratchet.get("legacy_undocumented_allows", {})

    for m in sorted(rs_metrics, key=lambda x: x.rel_path):
        errors.extend(m.invariant_violations)
        if m.is_test_file:
            cap = test_caps.get(m.rel_path, MAX_TEST_RS_LINES)
            if m.total_lines > cap:
                kind = "legacy test ratchet" if m.rel_path in test_caps else f"max test budget ({MAX_TEST_RS_LINES})"
                errors.append(f"FILE SIZE: {m.rel_path} has {m.total_lines} lines > {cap} ({kind}). Split into focused tests!")
            elif m.rel_path in test_caps and cap - m.total_lines >= 50:
                notes.append(f"Ratchet improved: {m.rel_path} shrunk {cap} -> {m.total_lines} lines (run --tighten)")
            continue

        cap = prod_caps.get(m.rel_path, MAX_PROD_RS_LINES)
        if m.prod_lines > cap:
            kind = "legacy monolith ratchet" if m.rel_path in prod_caps else f"max prod budget ({MAX_PROD_RS_LINES})"
            errors.append(f"FILE SIZE: {m.rel_path} has {m.prod_lines} prod lines > {cap} ({kind}). Extract a submodule!")
        elif m.rel_path in prod_caps and cap - m.prod_lines >= 50:
            notes.append(f"Ratchet improved: {m.rel_path} shrunk {cap} -> {m.prod_lines} prod lines (run --tighten)")

        file_fn_caps = rs_fn_caps.get(m.rel_path, {})
        for fn_name, length in sorted(m.long_fns.items()):
            fcap = file_fn_caps.get(fn_name, MAX_PROD_RS_FN_LINES)
            if length > fcap:
                kind = "legacy fn ratchet" if fn_name in file_fn_caps else f"max fn budget ({MAX_PROD_RS_FN_LINES})"
                errors.append(f"FN LENGTH: {m.rel_path}::fn {fn_name} is {length} lines > {fcap} ({kind}). Decompose into helpers!")

        if m.too_many_args_allows > tma_caps.get(m.rel_path, 0):
            errors.append(
                f"PARAM BLOAT: {m.rel_path} has {m.too_many_args_allows} `#[allow(clippy::too_many_arguments)]` > {tma_caps.get(m.rel_path, 0)}."
            )
        if m.undocumented_allows > allow_caps.get(m.rel_path, 0):
            errors.append(
                f"UNDOCUMENTED ALLOW: {m.rel_path} has {m.undocumented_allows} undocumented prod `#[allow(...)]` > {allow_caps.get(m.rel_path, 0)}. Add `// allow: <reason>`!"
            )

    for m in sorted(py_metrics, key=lambda x: x.rel_path):
        cap = py_caps.get(m.rel_path, MAX_PY_FILE_LINES)
        if m.total_lines > cap:
            kind = "legacy py ratchet" if m.rel_path in py_caps else f"max py budget ({MAX_PY_FILE_LINES})"
            errors.append(f"FILE SIZE: {m.rel_path} has {m.total_lines} lines > {cap} ({kind}). Split into focused modules!")
        file_fn_caps = py_fn_caps.get(m.rel_path, {})
        for fn_name, length in sorted(m.long_fns.items()):
            fcap = file_fn_caps.get(fn_name, MAX_PROD_PY_FN_LINES)
            if length > fcap:
                kind = "legacy py fn ratchet" if fn_name in file_fn_caps else f"max py fn budget ({MAX_PROD_PY_FN_LINES})"
                errors.append(f"FN LENGTH: {m.rel_path}::def {fn_name} is {length} lines > {fcap} ({kind}). Decompose into helpers!")

    for m in sorted(js_ts_metrics, key=lambda x: x.rel_path):
        cap = js_caps.get(m.rel_path, MAX_JS_TS_FILE_LINES)
        if m.total_lines > cap:
            kind = "legacy js/ts ratchet" if m.rel_path in js_caps else f"max js/ts budget ({MAX_JS_TS_FILE_LINES})"
            errors.append(f"FILE SIZE: {m.rel_path} has {m.total_lines} lines > {cap} ({kind}). Split into focused modules!")

    return errors, notes


def print_summary(
    rs_metrics: list[RustFileMetrics],
    py_metrics: list[PyFileMetrics],
    js_ts_metrics: list[JsTsFileMetrics],
    current: dict[str, Any],
) -> None:
    print("=== pob2-core Structural Debt Summary ===")
    print(f"  Rust files scanned        : {len(rs_metrics)}")
    print(f"  Python files scanned      : {len(py_metrics)}")
    print(f"  JS/TS files scanned       : {len(js_ts_metrics)}")
    print(f"  Prod .rs > {MAX_PROD_RS_LINES} lines     : {len(current['legacy_prod_rs_lines'])}")
    print(f"  Test .rs > {MAX_TEST_RS_LINES} lines    : {len(current['legacy_test_rs_lines'])}")
    print(f"  Tools .py > {MAX_PY_FILE_LINES} lines    : {len(current['legacy_py_file_lines'])}")
    print(f"  SDK/UI .js/.ts > {MAX_JS_TS_FILE_LINES}     : {len(current['legacy_js_ts_file_lines'])}")
    print(f"  Prod Rust fns > {MAX_PROD_RS_FN_LINES} lines : {sum(len(v) for v in current['legacy_long_rs_fns'].values())}")
    print(f"  Prod Py defs > {MAX_PROD_PY_FN_LINES} lines  : {sum(len(v) for v in current['legacy_long_py_fns'].values())}")
    print(f"  too_many_arguments allows : {sum(current['legacy_too_many_arguments_allows'].values())}")
    print(f"  undocumented prod allows  : {sum(current['legacy_undocumented_allows'].values())}")
    print(f"  forbid(unsafe_code) crates: {len(FORBID_UNSAFE_CRATES)} strict + {len(WASM_FORBID_UNSAFE_CRATES)} wasm32")
    top_rs = sorted(current["legacy_prod_rs_lines"].items(), key=lambda kv: -kv[1])[:10]
    if top_rs:
        print("  Top 10 largest production Rust files:")
        for rel, ln in top_rs:
            print(f"    {ln:6d}  {rel}")


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="Programmatic structural quality gate for pob2-core")
    ap.add_argument("--root", type=pathlib.Path, default=DEFAULT_REPO_ROOT, help="Repository root to inspect")
    ap.add_argument("--init-ratchet", action="store_true", help="Write current baseline to tools/ci/structure-ratchet.json")
    ap.add_argument("--tighten", action="store_true", help="Shrink structure-ratchet.json to lock in improvements")
    ap.add_argument("--summary", action="store_true", help="Print structural debt summary")
    args = ap.parse_args(argv)

    repo_root = args.root.resolve()
    ratchet_path = repo_root / RATCHET_REL
    rs_metrics, py_metrics, js_ts_metrics = collect_metrics(repo_root)
    current = build_ratchet(rs_metrics, py_metrics, js_ts_metrics)

    if args.init_ratchet:
        ratchet_path.parent.mkdir(parents=True, exist_ok=True)
        ratchet_path.write_text(json.dumps(current, indent=2) + "\n", encoding="utf-8")
        print(
            f"Initialized {RATCHET_REL.as_posix()}: "
            f"{len(current['legacy_prod_rs_lines'])} oversized prod .rs, "
            f"{len(current['legacy_test_rs_lines'])} oversized test .rs, "
            f"{len(current['legacy_py_file_lines'])} oversized .py, "
            f"{len(current['legacy_js_ts_file_lines'])} oversized .js/.ts, "
            f"{sum(len(v) for v in current['legacy_long_rs_fns'].values())} long Rust fns, "
            f"{sum(len(v) for v in current['legacy_long_py_fns'].values())} long Python defs."
        )
        return 0

    if not ratchet_path.exists():
        print(f"FAIL: Missing {RATCHET_REL.as_posix()}. Run with --init-ratchet once.", file=sys.stderr)
        return 1

    ratchet = json.loads(ratchet_path.read_text(encoding="utf-8"))
    if args.tighten:
        ratchet = tighten_ratchet(ratchet, current)
        ratchet_path.write_text(json.dumps(ratchet, indent=2) + "\n", encoding="utf-8")
        print(f"Tightened {RATCHET_REL.as_posix()} cleanly.")

    errors, notes = verify_against_ratchet(repo_root, rs_metrics, py_metrics, js_ts_metrics, ratchet)
    if args.summary:
        print_summary(rs_metrics, py_metrics, js_ts_metrics, current)
    for note in notes:
        print(f"NOTE: {note}")
    if errors:
        print(f"FAIL: {len(errors)} structural violation(s) detected:", file=sys.stderr)
        for err in errors:
            print(f"  - {err}", file=sys.stderr)
        return 1

    print(
        f"PASS: Structural gate clean across {len(rs_metrics)} Rust, {len(py_metrics)} Python, "
        f"and {len(js_ts_metrics)} JS/TS files (0 regressions, 0 C1/boundary/hygiene violations)."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
