#!/usr/bin/env python3
"""pob2core tests: engine parity with the PoB2 baseline on Mike's moonlaif + API contract checks.
Run: python3 tests/test_pob2core.py   (or bin/pob2 --selftest)"""
import json
import os
import socket
import subprocess
import sys
import tempfile
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "python"))
from pob2core import Engine, EngineError, Pool, load_input  # noqa: E402

FIX = os.path.join(ROOT, "tests", "fixtures")
CHAR = os.path.join(FIX, "moonlaif.char.json")
BASE = json.load(open(os.path.join(FIX, "moonlaif.baseline.json")))["minions"]
# group index -> minion type, from PoB2's own Full DPS run (pob2-build-check baseline)
IL_GROUPS = {4: "Metadata/Monsters/PlagueBringer/TwilightOrderPlagueBringer",
             8: "Metadata/Monsters/BogBodies/BogCorpseOneHandAxe"}

results = []
STATE = {}


def check(name, cond, detail=""):
    results.append((name, bool(cond)))
    print(f"{'PASS' if cond else 'FAIL'} {name}" + (f"  ({detail})" if detail and not cond else ""))


def close(a, b, rel=1e-9):
    return a is not None and b is not None and abs(a - b) <= rel * max(1.0, abs(b))


def test_sniff():
    d = tempfile.mkdtemp()
    for name, text, idx in (("a.xml", "<PathOfBuilding2/>", 0), ("a.json", '{"character":{}}', 2), ("a.txt", "eNrtfQ==\n", 1)):
        p = os.path.join(d, name)
        open(p, "w").write(text)
        got = load_input(p)
        check(f"sniff {name}", got[idx] is not None and sum(x is not None for x in got) == 1)


def test_engine():
    with Engine() as e:
        info = e.call("load", json=open(CHAR).read())
        check("load: Witch/Lich lvl 97", info["class"] == "Witch" and info["ascendancy"] == "Lich" and info["level"] == 97, info)
        check("groups: 10 socket groups", len(e.groups()) == 10)
        for g, mt in IL_GROUPS.items():
            e.call("set_main", group=g)
            e.call("set_fulldps", groups=[g])
            s = e.summary()
            check(f"group {g}: minion type", s["minion"].get("type") == mt, s["minion"].get("type"))
            check(f"group {g}: minion CombinedDPS == PoB2 baseline", close(s["minion"]["CombinedDPS"], BASE[mt]["CombinedDPS"]),
                  f'{s["minion"]["CombinedDPS"]} vs {BASE[mt]["CombinedDPS"]}')
            check(f"group {g}: Infernal Legion ignite == PoB2 baseline", close(s.get("infernalLegionIgniteDPS"), BASE[mt]["IL_IgniteDPS"]),
                  f'{s.get("infernalLegionIgniteDPS")} vs {BASE[mt]["IL_IgniteDPS"]}')
            check(f"group {g}: minion Life == baseline", close(s["minion"]["Life"], BASE[mt]["Life"]))

        # what-if: a no-op override reproduces the base exactly; add then compare
        w0 = e.whatif()
        check("whatif(no-op) delta is zero", all(abs(v["delta"]) < 1e-6 for v in w0["delta"].values()), w0["delta"])
        np = e.nodepower(stat="AllDPS", maxDepth=2, limit=5)
        check("nodepower returns ranked rows", len(np["nodes"]) == 5 and np["nodes"][0]["value"] >= np["nodes"][-1]["value"])
        top = e.nodepower(stat="AllDPS", maxDepth=1, limit=1)["nodes"][0]  # adjacent, so allocate needs no path
        w = e.whatif(add=[top["id"]], stats=["AllDPS"])
        check("whatif(add top node) == its nodepower value", close(w["delta"]["AllDPS"]["delta"], top["value"], 1e-6),
              f'{w["delta"]["AllDPS"]["delta"]} vs {top["value"]}')

        # sharding partitions the sweep exactly (every node once, same values)
        full = {r["id"]: r["value"] for r in e.nodepower(stat="AllDPS", maxDepth=2)["nodes"]}
        STATE["np_full"] = full
        STATE["xml"] = e.call("export")["xml"]
        parts = [e.nodepower(stat="AllDPS", maxDepth=2, shard=[i, 3]) for i in (1, 2, 3)]
        merged = {}
        dup = False
        for p in parts:
            for r in p["nodes"]:
                dup |= r["id"] in merged
                merged[r["id"]] = r["value"]
        check("shards cover every node once", not dup and set(merged) == set(full), f"{len(merged)} vs {len(full)}")
        check("shard values match unsharded", all(close(merged[k], full[k], 1e-9) for k in full))

        # real allocation agrees with the override path
        before = e.summary()
        check("top adjacent node has dist 1", top.get("dist") == 1, top)
        e.call("allocate", ids=[top["id"]])
        if True:
            after = e.summary()
            d_real = (after["player"]["CombinedDPS"] + after["minion"]["CombinedDPS"]) - (before["player"]["CombinedDPS"] + before["minion"]["CombinedDPS"])
            check("allocate(dist-1 node) matches whatif delta", close(d_real, top["value"], 1e-6), f"{d_real} vs {top['value']}")
            e.call("deallocate", ids=[top["id"]])
            back = e.summary()
            check("deallocate restores the build", close(back["minion"]["CombinedDPS"], before["minion"]["CombinedDPS"]))

        try:
            e.call("nope")
            check("unknown method errors", False)
        except EngineError as ex:
            check("unknown method errors", ex.code == "no_method")
        try:
            e.whatif(add=[999999999])
            check("bad node id errors", False)
        except EngineError as ex:
            check("bad node id errors", ex.code == "not_found")


def test_daemon():
    sock = os.path.join(tempfile.mkdtemp(), "pob2.sock")
    pob2 = os.path.join(ROOT, "bin", "pob2")
    srv = subprocess.Popen([pob2, "serve", "--socket", sock, "--workers", "2"], stderr=subprocess.PIPE, text=True)
    try:
        ready = json.loads(srv.stderr.readline())
        check("daemon: ready line", ready.get("ready") and os.path.exists(sock))
        r = subprocess.run([pob2, "--socket", sock, "summary", CHAR, "--main", "8", "--fulldps", "8"], capture_output=True, text=True)
        s = json.loads(r.stdout)
        mt = IL_GROUPS[8]
        check("daemon: one-shot summary via socket", close(s.get("infernalLegionIgniteDPS"), BASE[mt]["IL_IgniteDPS"]), r.stdout[:200])
        t = time.perf_counter()
        r = subprocess.run([pob2, "--socket", sock, "whatif", ".", "--add", "0", "--stat", "Life"], capture_output=True, text=True)
        check("daemon: '.' reuses loaded build (bad id -> structured error)", r.returncode == 1 and "not_found" in r.stdout, r.stdout)
        r = subprocess.run([pob2, "--socket", sock, "call", "ping"], capture_output=True, text=True)
        check("daemon: call ping (2 workers)", json.loads(r.stdout).get("pong") is True and json.loads(r.stdout).get("workers") == 2, r.stdout)
        if STATE.get("np_full"):
            # daemon state is still main=8, Full DPS=[8] from the summary above, same as the engine test
            r = subprocess.run([pob2, "--socket", sock, "nodepower", ".", "--stat", "AllDPS", "--max-depth", "2"], capture_output=True, text=True)
            d = json.loads(r.stdout)
            got = {x["id"]: x["value"] for x in d["nodes"]}
            check("daemon: pooled nodepower == single-engine sweep", d.get("workers") == 2 and set(got) == set(STATE["np_full"])
                  and all(close(got[k], STATE["np_full"][k], 1e-9) for k in got), f'{d.get("workers")} {len(got)} vs {len(STATE["np_full"])}')
        c = socket.socket(socket.AF_UNIX)
        c.connect(sock)
        c.sendall(b'{"id":9,"method":"shutdown"}\n')
        c.recv(100)
        c.close()
        srv.wait(timeout=10)
        check("daemon: shutdown removes socket", not os.path.exists(sock))
    finally:
        if srv.poll() is None:
            srv.kill()


def test_stdio_xml_code():
    """serve over stdio; load the engine's own XML export and the same build as a PoB build code."""
    import base64, zlib
    xml = STATE.get("xml")
    if not xml:
        check("stdio: have exported xml", False)
        return
    code = base64.urlsafe_b64encode(zlib.compress(xml.encode())).decode()
    reqs = [{"id": 1, "method": "load", "params": {"xml": xml}},
            {"id": 2, "method": "set_main", "params": {"group": 8}},
            {"id": 3, "method": "set_fulldps", "params": {"groups": [8]}},
            {"id": 4, "method": "summary"},
            {"id": 5, "method": "load", "params": {"code": code}},
            {"id": 6, "method": "set_main", "params": {"group": 8}},
            {"id": 7, "method": "set_fulldps", "params": {"groups": [8]}},
            {"id": 8, "method": "summary"},
            {"id": 9, "method": "shutdown"}]
    p = subprocess.run([os.path.join(ROOT, "bin", "pob2"), "serve"], input="\n".join(json.dumps(r) for r in reqs) + "\n",
                       capture_output=True, text=True, timeout=120)
    resp = {r["id"]: r for r in map(json.loads, p.stdout.splitlines())}
    check("stdio: ready + bye", resp.get(0, {}).get("result", {}).get("ready") and resp.get(9, {}).get("result", {}).get("bye"))
    mt = IL_GROUPS[8]
    for rid, label in ((4, "xml"), (8, "code")):
        il = resp.get(rid, {}).get("result", {}).get("infernalLegionIgniteDPS")
        check(f"stdio: {label} load reproduces IL ignite", close(il, BASE[mt]["IL_IgniteDPS"]), f"{il} {resp.get(rid)}"[:300])


def main():
    t0 = time.time()
    test_sniff()
    test_engine()
    test_daemon()
    test_stdio_xml_code()
    bad = [n for n, ok in results if not ok]
    print(f"{len(results) - len(bad)}/{len(results)} passed in {time.time() - t0:.1f}s")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
