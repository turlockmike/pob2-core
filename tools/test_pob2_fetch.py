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
    assert tool.main(["https://mobalytics.gg/poe-2/builds/test-build", "--resolve-only"]) == 0


def test_mobalytics_preloaded_state_parser():
    tool = load_tool()
    html = (
        '<!doctype html><html><script>window.__PRELOADED_STATE__ = {'
        '"build":{"className":"Duelist","ascendancyName":"Knight","level":90,'
        '"allocatedNodes":[1001,1002],'
        '"skillGems":[{"activeGem":{"name":"Summon Squire","level":20},"supportGems":["Melee Splash"]}],'
        '"equipment":{"amulet":{"rarity":"RARE","name":"Test Locket","base":"Solar Amulet","explicitMods":["+3 to Level of all Minion Skills"]}}'
        '}};</script></html>'
    )
    xml = tool.parse_mobalytics_html(html)
    assert '<Build level="90" className="Duelist" ascendClassName="Knight"' in xml
    assert 'nodes="1001,1002"' in xml
    assert 'nameSpec="Summon Squire"' in xml
    assert 'nameSpec="Melee Splash"' in xml
    assert 'name="Amulet"' in xml
    assert "Solar Amulet" in xml


if __name__ == "__main__":
    test_selftest_passes()
    test_cli_exit_codes()
    test_mobalytics_preloaded_state_parser()
    print("test_pob2_fetch: ok")
    sys.exit(0)
