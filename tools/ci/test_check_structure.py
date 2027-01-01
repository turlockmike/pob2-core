#!/usr/bin/env python3
"""Unit tests for tools/ci/check_structure.py."""

from __future__ import annotations

import json
import pathlib
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import check_structure as cs


def _write(root: pathlib.Path, rel: str, content: str) -> pathlib.Path:
    p = root / rel
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(content, encoding="utf-8")
    return p


def _make_clean_repo(root: pathlib.Path) -> None:
    _write(root, "crates/pob2-model/src/lib.rs", "#![forbid(unsafe_code)]\npub fn ok() -> i32 { 1 }\n")
    _write(
        root,
        "crates/pob2-calc/src/lib.rs",
        '#! [cfg_attr(target_arch = "wasm32", forbid(unsafe_code))]\n'.replace(" ", "", 1)
        + "pub fn calc() -> i32 { 2 }\n",
    )
    _write(root, "tools/helper.py", "def ok():\n    return 1\n")
    _write(root, "sdk/ts/src/index.js", "export const ok = 1;\n")
    _write(root, "ui/src/app.js", "export const app = 1;\n")
    rc = cs.main(["--root", str(root), "--init-ratchet"])
    assert rc == 0


class CheckStructureTests(unittest.TestCase):
    def test_clean_repo_passes(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            _make_clean_repo(root)
            self.assertEqual(cs.main(["--root", str(root)]), 0)

    def test_prod_rs_file_budget_catches_overflow_and_ignores_cfg_test(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            _make_clean_repo(root)
            # 600 prod lines + 500 cfg(test) lines should pass prod budget (<= 800).
            prod_body = "\n".join(f"pub fn f_{i}() -> i32 {{ {i} }}" for i in range(600))
            test_body = "\n".join(f"    #[test] fn t_{i}() {{}}" for i in range(500))
            _write(
                root,
                "crates/pob2-model/src/big_ok.rs",
                f"{prod_body}\n#[cfg(test)]\nmod tests {{\n{test_body}\n}}\n",
            )
            self.assertEqual(cs.main(["--root", str(root)]), 0)

            # 805 prod lines must fail.
            too_big = "\n".join(f"pub fn g_{i}() -> i32 {{ {i} }}" for i in range(805))
            _write(root, "crates/pob2-model/src/too_big.rs", too_big + "\n")
            rs, py, js = cs.collect_metrics(root)
            ratchet = json.loads((root / cs.RATCHET_REL).read_text(encoding="utf-8"))
            errs, _ = cs.verify_against_ratchet(root, rs, py, js, ratchet)
            self.assertTrue(any("FILE SIZE" in e and "too_big.rs" in e for e in errs), errs)

    def test_test_rs_file_budget(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            _make_clean_repo(root)
            lines = "\n".join(f"#[test] fn t_{i}() {{}}" for i in range(1005))
            _write(root, "crates/pob2-model/tests/giant.rs", lines + "\n")
            rs, py, js = cs.collect_metrics(root)
            ratchet = json.loads((root / cs.RATCHET_REL).read_text(encoding="utf-8"))
            errs, _ = cs.verify_against_ratchet(root, rs, py, js, ratchet)
            self.assertTrue(any("FILE SIZE" in e and "giant.rs" in e for e in errs), errs)

    def test_long_rust_and_python_functions_caught(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            _make_clean_repo(root)
            body = "\n".join(f"    let x_{i} = {i};" for i in range(125))
            _write(root, "crates/pob2-model/src/long_fn.rs", f"pub fn mega() {{\n{body}\n}}\n")
            py_body = "\n".join(f"    x_{i} = {i}" for i in range(105))
            _write(root, "tools/long_py.py", f"def mega_py():\n{py_body}\n    return 0\n")
            rs, py, js = cs.collect_metrics(root)
            ratchet = json.loads((root / cs.RATCHET_REL).read_text(encoding="utf-8"))
            errs, _ = cs.verify_against_ratchet(root, rs, py, js, ratchet)
            self.assertTrue(any("FN LENGTH" in e and "fn mega" in e for e in errs), errs)
            self.assertTrue(any("FN LENGTH" in e and "def mega_py" in e for e in errs), errs)

    def test_py_and_js_ts_file_budgets(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            _make_clean_repo(root)
            _write(root, "tools/huge.py", "\n".join(f"X_{i} = {i}" for i in range(810)) + "\n")
            _write(root, "ui/src/huge.js", "\n".join(f"export const x{i} = {i};" for i in range(810)) + "\n")
            rs, py, js = cs.collect_metrics(root)
            ratchet = json.loads((root / cs.RATCHET_REL).read_text(encoding="utf-8"))
            errs, _ = cs.verify_against_ratchet(root, rs, py, js, ratchet)
            self.assertTrue(any("FILE SIZE" in e and "tools/huge.py" in e for e in errs), errs)
            self.assertTrue(any("FILE SIZE" in e and "ui/src/huge.js" in e for e in errs), errs)

    def test_allow_suppression_discipline(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            _make_clean_repo(root)
            _write(
                root,
                "crates/pob2-model/src/allows.rs",
                "// allow: documented ok\n#[allow(dead_code)]\npub fn ok() {}\n"
                "#[allow(clippy::too_many_arguments)]\npub fn bad() {}\n",
            )
            rs, py, js = cs.collect_metrics(root)
            ratchet = json.loads((root / cs.RATCHET_REL).read_text(encoding="utf-8"))
            errs, _ = cs.verify_against_ratchet(root, rs, py, js, ratchet)
            self.assertTrue(any("PARAM BLOAT" in e for e in errs), errs)
            self.assertTrue(any("UNDOCUMENTED ALLOW" in e for e in errs), errs)

    def test_c1_pure_core_and_forbid_unsafe_hard_bans(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            _make_clean_repo(root)
            # Remove forbid(unsafe_code) from pob2-model and add std::fs + unsafe.
            _write(
                root,
                "crates/pob2-model/src/lib.rs",
                "pub fn bad() { let _ = std::fs::read(\"x\"); unsafe {} }\n",
            )
            rs, py, js = cs.collect_metrics(root)
            ratchet = json.loads((root / cs.RATCHET_REL).read_text(encoding="utf-8"))
            errs, _ = cs.verify_against_ratchet(root, rs, py, js, ratchet)
            self.assertTrue(any("C1 FORBID UNSAFE" in e for e in errs), errs)
            self.assertTrue(any("C1 PURE CORE" in e and "std::fs" in e for e in errs), errs)
            self.assertTrue(any("C1 NO UNSAFE" in e for e in errs), errs)

    def test_core_ui_boundary_and_public_hygiene_hard_bans(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            _make_clean_repo(root)
            _write(
                root,
                "crates/pob2-runtime/src/lib.rs",
                '#! [forbid(unsafe_code)]\n'.replace(" ", "", 1)
                + 'pub const BAD: &str = "apps/pob-redux/target/pob-redux.exe";\n',
            )
            bad_user = "C:\\Users\\" + "micha\\secret.txt"
            bad_ws = "C:\\" + "workspace\\private"
            bad_ip = "192." + "168.1.99"
            bad_cookie = "POE" + "SESSID=deadbeef"
            _write(root, "docs/leak.md", f"{bad_user}\n{bad_ws}\n{bad_ip}\n{bad_cookie}\n")
            rs, py, js = cs.collect_metrics(root)
            ratchet = json.loads((root / cs.RATCHET_REL).read_text(encoding="utf-8"))
            errs, _ = cs.verify_against_ratchet(root, rs, py, js, ratchet)
            self.assertTrue(any("CORE/UI BOUNDARY" in e for e in errs), errs)
            self.assertTrue(any("personal_user_path" in e for e in errs), errs)
            self.assertTrue(any("personal_workspace_path" in e for e in errs), errs)
            self.assertTrue(any("lan_ip" in e for e in errs), errs)
            self.assertTrue(any("session_cookie" in e for e in errs), errs)

    def test_ratchet_tighten_only_shrinks(self) -> None:
        existing = {
            "legacy_prod_rs_lines": {"a.rs": 900, "b.rs": 850},
            "legacy_test_rs_lines": {},
            "legacy_py_file_lines": {},
            "legacy_js_ts_file_lines": {},
            "legacy_long_rs_fns": {"a.rs": {"big": 150}},
            "legacy_long_py_fns": {},
            "legacy_too_many_arguments_allows": {},
            "legacy_undocumented_allows": {},
        }
        current = {
            "legacy_prod_rs_lines": {"a.rs": 820, "b.rs": 870},
            "legacy_test_rs_lines": {},
            "legacy_py_file_lines": {},
            "legacy_js_ts_file_lines": {},
            "legacy_long_rs_fns": {"a.rs": {"big": 130}},
            "legacy_long_py_fns": {},
            "legacy_too_many_arguments_allows": {},
            "legacy_undocumented_allows": {},
        }
        tight = cs.tighten_ratchet(existing, current)
        self.assertEqual(tight["legacy_prod_rs_lines"]["a.rs"], 820)
        self.assertEqual(tight["legacy_prod_rs_lines"]["b.rs"], 850)  # never raised
        self.assertEqual(tight["legacy_long_rs_fns"]["a.rs"]["big"], 130)


if __name__ == "__main__":
    unittest.main()
