"""Runs `tools/pob2-fetch.py --selftest` (offline: link table, CAP-02 §5 codec, validation,
loopback HTTP). Usage: `python3 tools/test_pob2_fetch.py` or any pytest-style runner."""
import importlib.util
import os
import sys


# @spec CAP-02#5
def load_tool():
    path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "pob2-fetch.py")
    spec = importlib.util.spec_from_file_location("pob2_fetch", path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


# @spec CAP-02#5
def test_selftest_passes():
    assert load_tool().selftest() == 0


# @spec CAP-02#5
def test_cli_exit_codes():
    tool = load_tool()
    assert tool.main(["--selftest"]) == 0
    assert tool.main(["https://example.com/nope", "--resolve-only"]) == 1
    assert tool.main(["https://pobb.in/abc", "--resolve-only"]) == 0


if __name__ == "__main__":
    test_selftest_passes()
    test_cli_exit_codes()
    print("test_pob2_fetch: ok")
    sys.exit(0)
