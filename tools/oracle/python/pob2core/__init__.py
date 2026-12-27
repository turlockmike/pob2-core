"""pob2core — Python client for the PoB2 calc engine (persistent LuaJIT worker over JSON lines).

    from pob2core import Engine
    with Engine() as e:
        e.load(json=open("char.json").read())
        e.summary(); e.whatif(add=[12345]); e.nodepower(stat="CombinedDPS", limit=20)

Pool(n) runs n engines and shards node-power sweeps across them.
"""
import json
import os
import shutil
import subprocess
import threading
import time
from concurrent.futures import ThreadPoolExecutor

# Layout: <repo>/tools/oracle/python/pob2core/__init__.py
#   ORACLE_DIR = <repo>/tools/oracle   (lua/server.lua, lua/pob2core/init.lua)
#   REPO_ROOT  = <repo>                (vendor/PathOfBuilding-PoE2/src, fixtures/)
ORACLE_DIR = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
REPO_ROOT = os.path.dirname(os.path.dirname(ORACLE_DIR))
ROOT = REPO_ROOT
LUA_DIR = os.path.join(ORACLE_DIR, "lua")
DEFAULT_POB = os.environ.get("POB2_DIR") or os.path.join(REPO_ROOT, "vendor", "PathOfBuilding-PoE2")
FIXTURES_DIR = os.path.join(REPO_ROOT, "fixtures")


class EngineError(RuntimeError):
    # @spec CAP-12#4
    def __init__(self, err):
        self.code = err.get("code", "engine") if isinstance(err, dict) else "engine"
        self.detail = err
        super().__init__(err.get("message", str(err)) if isinstance(err, dict) else str(err))


# @spec CAP-12#4
def find_luajit():
    for c in (os.environ.get("POB2_LUAJIT"), shutil.which("luajit"), os.path.expanduser("~/.local/bin/luajit")):
        if c and os.access(c, os.X_OK):
            return c
    raise EngineError({"code": "no_luajit", "message": "LuaJIT not found; set POB2_LUAJIT"})


# @spec CAP-12#4
def engine_env(pob_dir):
    rt = os.path.join(pob_dir, "runtime", "lua")
    env = dict(os.environ)
    env["LUA_PATH"] = ";".join([f"{rt}/?.lua", f"{rt}/?/init.lua", f"{LUA_DIR}/?.lua", f"{LUA_DIR}/?/init.lua",
                                "./?.lua", "./?/init.lua", ""]) + ";"
    cpath = [os.path.expanduser("~/.local/lib/lua/5.1/?.so"), "/usr/local/lib/lua/5.1/?.so",
             "/usr/lib/x86_64-linux-gnu/lua/5.1/?.so", os.path.join(pob_dir, "runtime", "?.dll")]
    env["LUA_CPATH"] = ";".join(cpath) + ";;"
    return env


class Engine:
    """One warm PoB2 engine process. Thread-safe (calls are serialized)."""

    # @spec CAP-12#4
    def __init__(self, pob_dir=None, luajit=None, quiet=True, precision=None, stderr=None):
        """precision: None/14 = v0 LuaJIT tostring output (14 significant digits);
        17 = round-trip exact binary64 floats (%.17g) for oracle snapshot capture (CAP-12 §4).
        stderr: optional file object receiving the engine's boot/log chatter (overrides quiet)."""
        self.pob_dir = pob_dir or DEFAULT_POB
        src = os.path.join(self.pob_dir, "src")
        if not os.path.isfile(os.path.join(src, "HeadlessWrapper.lua")):
            raise EngineError({"code": "no_pob", "message": f"no PoB2 checkout at {self.pob_dir} (git submodule update --init)"})
        server = os.path.join(LUA_DIR, "server.lua")
        if not os.path.isfile(server):
            raise EngineError({"code": "no_server", "message": f"oracle RPC server missing at {server}"})
        env = engine_env(self.pob_dir)
        if precision is not None:
            if int(precision) not in (14, 17):
                raise EngineError({"code": "bad_args", "message": f"precision must be 14 or 17, got {precision}"})
            env["POB2_FLOAT_DIGITS"] = str(int(precision))
        self._lock = threading.Lock()
        self._id = 0
        t0 = time.perf_counter()
        self.proc = subprocess.Popen(
            [luajit or find_luajit(), server], cwd=src, env=env,
            stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=stderr if stderr is not None else (subprocess.DEVNULL if quiet else None), text=True, bufsize=1)
        ready = self._read()
        if "error" in ready:
            raise EngineError(ready["error"])
        self.boot_s = time.perf_counter() - t0

    # @spec CAP-12#4
    def _read(self):
        line = self.proc.stdout.readline()
        if not line:
            raise EngineError({"code": "dead", "message": f"engine exited rc={self.proc.poll()}"})
        return json.loads(line)

    # @spec CAP-12#4
    def call(self, method, **params):
        with self._lock:
            self._id += 1
            self.proc.stdin.write(json.dumps({"id": self._id, "method": method, "params": params}) + "\n")
            self.proc.stdin.flush()
            resp = self._read()
        if "error" in resp:
            raise EngineError(resp["error"])
        res = resp["result"]
        if isinstance(res, dict) and "ms" in resp:
            res.setdefault("_ms", resp["ms"])
        return res

    # @spec CAP-12#4
    def raw(self, line):
        """Forward one raw JSON request line, return the raw response line (daemon passthrough)."""
        with self._lock:
            self.proc.stdin.write(line.rstrip("\n") + "\n")
            self.proc.stdin.flush()
            return self.proc.stdout.readline()

    # convenience wrappers
    # @spec CAP-12#4
    def load(self, xml=None, code=None, json=None, path=None):
        if path:
            xml, code, json = load_input(path)
        return self.call("load", **{k: v for k, v in (("xml", xml), ("code", code), ("json", json)) if v})

    # @spec CAP-12#4, CAP-12#6.3
    def summary(self):
        return self.call("summary")

    # @spec CAP-12#4, CAP-12#6.3
    def groups(self):
        return self.call("groups")

    # @spec CAP-12#4, CAP-12#6.3
    def whatif(self, add=(), remove=(), stats=None, fast=False, fulldps=True):
        p = {"add": list(add), "remove": list(remove), "fast": fast, "fulldps": fulldps}
        if stats:
            p["stats"] = list(stats)
        return self.call("whatif", **p)

    # @spec CAP-12#4, CAP-12#6.3
    def nodepower(self, **opts):
        return self.call("nodepower", **opts)

    # @spec CAP-12#4
    def close(self):
        if self.proc.poll() is None:
            try:
                self.proc.stdin.write('{"id":-1,"method":"shutdown"}\n')
                self.proc.stdin.flush()
                self.proc.wait(timeout=5)
            except Exception:
                self.proc.kill()

    # @spec CAP-12#4
    def __enter__(self):
        return self

    # @spec CAP-12#4
    def __exit__(self, *a):
        self.close()


# @spec CAP-12#4, CAP-12#5
def load_input(path):
    """Sniff a build file: PoB XML, GGG character JSON, or a PoB build code. Returns (xml, code, json)."""
    text = open(path, encoding="utf-8").read() if path != "-" else __import__("sys").stdin.read()
    s = text.lstrip()
    if s.startswith("<"):
        return text, None, None
    if s.startswith("{"):
        return None, None, text
    return None, s.strip(), None


class Pool:
    """n warm engines with the same build loaded; shards sweeps across them."""

    # @spec CAP-12#4
    def __init__(self, n, **kw):
        with ThreadPoolExecutor(n) as ex:
            self.engines = list(ex.map(lambda _: Engine(**kw), range(n)))

    # @spec CAP-12#4
    def each(self, method, **params):
        with ThreadPoolExecutor(len(self.engines)) as ex:
            return list(ex.map(lambda e: e.call(method, **params), self.engines))

    # @spec CAP-12#4
    def load(self, **kw):
        return self.each("load", **kw)[0]

    # @spec CAP-12#4, CAP-12#6.3
    def nodepower(self, limit=None, **opts):
        n = len(self.engines)
        t0 = time.perf_counter()
        with ThreadPoolExecutor(n) as ex:
            parts = list(ex.map(lambda ie: ie[1].call("nodepower", shard=[ie[0] + 1, n], **opts), enumerate(self.engines)))
        rows = sorted((r for p in parts for r in p["nodes"]), key=lambda r: r.get("value") or 0, reverse=True)
        return {"nodes": rows[:limit] if limit else rows, "candidates": sum(p["candidates"] for p in parts),
                "evals": sum(p["evals"] for p in parts), "workers": n, "stat": parts[0]["stat"],
                "ms": (time.perf_counter() - t0) * 1000, "worker_ms": [p["ms"] for p in parts]}

    # @spec CAP-12#4
    def close(self):
        for e in self.engines:
            e.close()

    # @spec CAP-12#4
    def __enter__(self):
        return self

    # @spec CAP-12#4
    def __exit__(self, *a):
        self.close()
