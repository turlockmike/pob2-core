"""pob2core.snapshot — CAP-12 §5 OracleSnapshot capture, canonical 17-digit JSON, and validation.

Snapshots are captured from the quarantined LuaJIT oracle (tools/oracle/lua/server.lua driving
vendor/PathOfBuilding-PoE2) with the server in 17-digit mode, then written as canonical JSON:
sorted keys, 2-space indent, ASCII, integers as integers, floats as %.17g (round-trip exact binary64).
`content_sha256` covers everything except the volatile fields (capture_time, timing, content_sha256).
"""
import hashlib
import json
import math
import os
import re
import subprocess
import tempfile
import time
from datetime import datetime, timezone

from . import DEFAULT_POB, LUA_DIR, REPO_ROOT, Engine, EngineError, find_luajit

SCHEMA = "pob2-oracle-snapshot/1"
CORPUS_SCHEMA = "pob2-corpus/1"
PRECISION = 17
VOLATILE_KEYS = ("capture_time", "timing", "content_sha256")
# Timing keys the oracle mixes into results; moved to the snapshot's `timing` section (CAP-12 §7.2).
TIMING_KEYS = frozenset({"load_ms", "boot_ms", "ms", "_ms", "wall_ms"})
CORRECTIONS_LUA = os.path.join(LUA_DIR, "pob2core", "corrections.lua")
DEFAULT_CORPUS = os.path.join(REPO_ROOT, "fixtures", "corpus.json")
LOAD_KEY = {"ggg_json": "json", "pob_xml": "xml", "pob_code": "code"}  # corpus format -> v0 load param
_MS_LINE = re.compile(r"(\btime:\s*)[\d.]+(\s*ms\b)", re.I)
_MISSING_NODE = re.compile(r"^missing node (\d+)$")


# ---------------------------------------------------------------- canonical JSON
# @spec CAP-12#4
def fmt_float(x):
    if not math.isfinite(x):
        raise ValueError(f"non-finite float {x!r} cannot be serialized (oracle omits non-finite values)")
    return "%.17g" % x


# @spec CAP-12#4, CAP-12#5
def dumps(obj, indent=2):
    """Canonical JSON text: sorted keys, ASCII, ints verbatim, floats %.17g, trailing newline."""
    out = []

    # @spec CAP-12#4
    def enc(o, lvl):
        pad = " " * (indent * (lvl + 1))
        end = " " * (indent * lvl)
        if o is None:
            out.append("null")
        elif o is True:
            out.append("true")
        elif o is False:
            out.append("false")
        elif isinstance(o, int):
            out.append(str(o))
        elif isinstance(o, float):
            out.append(fmt_float(o))
        elif isinstance(o, str):
            out.append(json.dumps(o, ensure_ascii=True))
        elif isinstance(o, dict):
            if not o:
                out.append("{}")
                return
            out.append("{\n")
            for i, k in enumerate(sorted(o)):
                if not isinstance(k, str):
                    raise TypeError(f"non-string key {k!r}")
                out.append(pad + json.dumps(k, ensure_ascii=True) + ": ")
                enc(o[k], lvl + 1)
                out.append(",\n" if i < len(o) - 1 else "\n")
            out.append(end + "}")
        elif isinstance(o, (list, tuple)):
            if not o:
                out.append("[]")
                return
            out.append("[\n")
            for i, v in enumerate(o):
                out.append(pad)
                enc(v, lvl + 1)
                out.append(",\n" if i < len(o) - 1 else "\n")
            out.append(end + "]")
        else:
            raise TypeError(f"cannot serialize {type(o).__name__}")

    enc(obj, 0)
    out.append("\n")
    return "".join(out)


# @spec CAP-12#4
def _parse_int(s):
    return -0.0 if s == "-0" else int(s)


# @spec CAP-12#4
def loads(text):
    """Parse JSON keeping every float exact (and -0 as -0.0)."""
    return json.loads(text, parse_int=_parse_int)


# @spec CAP-12#4
def float_literals(text):
    """All float literals in a JSON text, as written."""
    lits = []

    # @spec CAP-12#4
    def pf(s):
        lits.append(s)
        return float(s)

    json.loads(text, parse_float=pf, parse_int=_parse_int)
    return lits


# @spec CAP-12#4
def bad_float_literals(text):
    """Float literals that are not in canonical %.17g form (e.g. 14-digit LuaJIT tostring output)."""
    return [s for s in float_literals(text) if fmt_float(float(s)) != s]


# @spec CAP-12#4
def sig_digits(lit):
    mant = lit.lstrip("-").split("e")[0].split("E")[0].replace(".", "").lstrip("0")
    return len(mant)


# @spec CAP-12#5
def content_hash(snap):
    core = {k: v for k, v in snap.items() if k not in VOLATILE_KEYS}
    return hashlib.sha256(dumps(core).encode()).hexdigest()


# @spec CAP-12#5
def strip_timing(o):
    if isinstance(o, dict):
        return {k: strip_timing(v) for k, v in o.items() if k not in TIMING_KEYS}
    if isinstance(o, list):
        return [strip_timing(v) for v in o]
    return o


# @spec CAP-12#5, CAP-12#6.1
def correction_ids():
    """IDs of the upstream corrections the oracle applies (tools/oracle/lua/pob2core/corrections.lua)."""
    with open(CORRECTIONS_LUA, encoding="utf-8") as f:
        return sorted(set(re.findall(r'^\s*id = "([^"]+)",$', f.read(), re.M)))


# @spec CAP-12#4, CAP-12#5
def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 16), b""):
            h.update(chunk)
    return h.hexdigest()


# ---------------------------------------------------------------- corpus
# @spec CAP-12#5, CAP-12#6.1
def load_corpus(path=DEFAULT_CORPUS):
    corpus = json.load(open(path))
    if corpus.get("schema") != CORPUS_SCHEMA:
        raise ValueError(f"{path}: schema {corpus.get('schema')!r} != {CORPUS_SCHEMA!r}")
    return corpus


# @spec CAP-12#5, CAP-12#6.1
def corpus_entry(corpus, cid):
    for e in corpus["entries"]:
        if e["id"] == cid:
            return e
    raise KeyError(f"corpus has no entry {cid!r}")


# @spec CAP-12#4
def fork_commit(pob_dir=DEFAULT_POB):
    return subprocess.run(["git", "-C", pob_dir, "rev-parse", "HEAD"], capture_output=True, text=True,
                          check=True).stdout.strip()


# @spec CAP-12#5, CAP-12#6.3
def query_rpc(q):
    """Translate a corpus Query into the RPC calls run after a fresh `load` (v0 daemon semantics)."""
    cmd = q["command"]
    calls = []
    if cmd in ("info", "groups"):
        calls.append({"method": cmd, "params": {}})
    elif cmd == "summary":
        if "main" in q:
            calls.append({"method": "set_main", "params": {"group": q["main"]}})
        if "fulldps" in q:
            calls.append({"method": "set_fulldps", "params": {"groups": q["fulldps"]}})
        if "config" in q:
            calls.append({"method": "set_config", "params": {"config": q["config"]}})
        calls.append({"method": "summary", "params": {}})
    else:
        raise ValueError(f"unsupported Phase 0 query command {cmd!r}")
    return calls


# ---------------------------------------------------------------- oracle session
class Oracle:
    """A 17-digit oracle engine whose stderr log is captured to a temp file for diagnostics."""

    # @spec CAP-12#4
    def __init__(self, pob_dir=DEFAULT_POB, precision=PRECISION):
        self.log = tempfile.TemporaryFile("w+", encoding="utf-8")
        self.engine = Engine(pob_dir=pob_dir, precision=precision, stderr=self.log)
        self.boot_s = self.engine.boot_s
        self._id = 0
        self.ready = None

    # @spec CAP-12#4
    def log_since(self, pos):
        self.log.flush()
        self.log.seek(pos)
        text = self.log.read()
        self.log.seek(0, os.SEEK_END)
        return [_MS_LINE.sub(r"\1<ms>\2", ln) for ln in text.splitlines() if ln.strip()]

    # @spec CAP-12#4
    def log_pos(self):
        self.log.flush()
        return self.log.seek(0, os.SEEK_END)

    # @spec CAP-12#4
    def call(self, method, params=None):
        """One RPC; returns (result, engine_ms, wall_ms). Raises EngineError on an oracle error."""
        self._id += 1
        line = json.dumps({"id": self._id, "method": method, "params": params or {}})
        t0 = time.perf_counter()
        raw = self.engine.raw(line)
        wall = (time.perf_counter() - t0) * 1000
        if not raw:
            raise EngineError({"code": "dead", "message": f"oracle exited during {method}"})
        resp = loads(raw)
        if "error" in resp:
            raise EngineError(resp["error"])
        return resp["result"], resp.get("ms"), wall

    # @spec CAP-12#4
    def close(self):
        self.engine.close()
        self.log.close()

    # @spec CAP-12#4
    def __enter__(self):
        return self

    # @spec CAP-12#4
    def __exit__(self, *a):
        self.close()


# @spec CAP-12#4
def _luajit_version():
    try:
        r = subprocess.run([find_luajit(), "-v"], capture_output=True, text=True, timeout=10)
        return " ".join((r.stdout or r.stderr).split()[:2])
    except Exception as ex:  # recorded, not fatal
        return f"unknown ({ex})"


# @spec CAP-12#5, CAP-12#11
def capture(entry, phase=0, pob_dir=DEFAULT_POB, corpus_path=DEFAULT_CORPUS):
    """Capture one corpus entry's Phase-`phase` queries into an OracleSnapshot dict."""
    queries = entry["queries"][str(phase)]
    in_path = os.path.join(REPO_ROOT, entry["input"]["path"])
    text = open(in_path, encoding="utf-8").read()
    commit = fork_commit(pob_dir)
    t_start = time.perf_counter()
    records, timing_q, query_logs = [], {}, {}
    with Oracle(pob_dir) as orc:
        boot_log = orc.log_since(0)
        ping, _, _ = orc.call("ping")
        if ping.get("float_digits") != PRECISION:
            raise EngineError({"code": "precision", "message": f"oracle float_digits={ping.get('float_digits')}, want 17"})
        for q in queries:
            pos = orc.log_pos()
            t0 = time.perf_counter()
            _, load_ms, _ = orc.call("load", {LOAD_KEY[entry["format"]]: text})
            rpc, result, engine_ms = query_rpc(q), None, {}
            for c in rpc:
                result, ms, _ = orc.call(c["method"], c["params"])
                engine_ms[c["method"]] = ms
            records.append({"id": q["id"], "query": q,
                            "rpc": [{"method": "load", "params": {"input": entry["input"]["path"]}}] + rpc,
                            "outputs": strip_timing(result)})
            timing_q[q["id"]] = {"load_engine_ms": load_ms, "engine_ms": engine_ms,
                                 "wall_ms": (time.perf_counter() - t0) * 1000}
            lines = orc.log_since(pos)
            if lines:
                query_logs[q["id"]] = sorted(set(lines))
    missing = sorted(int(m.group(1)) for ln in boot_log for m in [_MISSING_NODE.match(ln)] if m)
    char = loads(text)
    char = char.get("character", char)
    alloc_hashes = set(char.get("passives", {}).get("hashes", []))
    snap = {
        "schema": SCHEMA,
        "corpus_id": entry["id"],
        "corpus": os.path.relpath(corpus_path, REPO_ROOT),
        "phase": phase,
        "input": {"path": entry["input"]["path"], "format": entry["format"], "sha256": sha256_file(in_path)},
        "config_variant": "saved",
        "oracle_commit": commit,
        "fork_commit": commit,
        "pack_hash": None,
        "precision": PRECISION,
        "oracle": {
            "engine": "pob2core-v0",
            "version": ping.get("version"),
            "luajit": _luajit_version(),
            "server_lua_sha256": sha256_file(os.path.join(LUA_DIR, "server.lua")),
            "init_lua_sha256": sha256_file(os.path.join(LUA_DIR, "pob2core", "init.lua")),
            "float_digits": ping.get("float_digits"),
        },
        "queries": records,
        "oracle_diagnostics": {
            # sorted: PoB loads uniques/rares in time-sliced coroutines, so raw line order is timing-dependent
            "boot_log_sorted": sorted(set(boot_log)),
            "query_logs": query_logs,
            "unresolved_tree_nodes": missing,
            "unresolved_tree_nodes_count": len(missing),
            "unresolved_tree_nodes_allocated": sorted(set(missing) & alloc_hashes),
            "errors": [],
        },
        "capture_time": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "timing": {"oracle_boot_s": orc.boot_s, "oracle_wall_ms": (time.perf_counter() - t_start) * 1000,
                   "queries": timing_q},
    }
    snap["content_sha256"] = content_hash(snap)
    return snap


# ---------------------------------------------------------------- validation
REQUIRED = ("schema", "corpus_id", "input", "oracle_commit", "fork_commit", "pack_hash", "precision", "oracle",
            "queries", "oracle_diagnostics", "capture_time", "timing", "content_sha256")


# @spec CAP-12#5, CAP-12#4
def validate(text, entry=None, phase=0):
    """Structural + precision checks on a snapshot file's text. Returns a list of problems ([] = clean)."""
    probs = []
    try:
        snap = loads(text)
    except ValueError as ex:
        return [f"invalid JSON: {ex}"]
    for k in REQUIRED:
        if k not in snap:
            probs.append(f"missing key {k}")
    if probs:
        return probs
    if snap["schema"] != SCHEMA:
        probs.append(f"schema {snap['schema']!r} != {SCHEMA!r}")
    if snap["precision"] != PRECISION:
        probs.append(f"precision {snap['precision']} != 17")
    if snap["oracle_commit"] != snap["fork_commit"]:
        probs.append("parity.commit_mismatch: oracle_commit != fork_commit")
    if dumps(snap) != text:
        probs.append("not canonical (key order / float format / whitespace differs from canonical dumps)")
    bad = bad_float_literals(text)
    if bad:
        probs.append(f"parity.precision_too_low: {len(bad)} non-17g float literal(s), e.g. {bad[:3]}")
    if content_hash(snap) != snap["content_sha256"]:
        probs.append("content_sha256 does not match content")
    ids = [q.get("id") for q in snap["queries"]]
    if len(set(ids)) != len(ids):
        probs.append("duplicate query ids")
    for q in snap["queries"]:
        if "outputs" not in q or "query" not in q:
            probs.append(f"query {q.get('id')} lacks query/outputs")
    if entry is not None:
        if snap["corpus_id"] != entry["id"]:
            probs.append(f"corpus_id {snap['corpus_id']!r} != {entry['id']!r}")
        want = [q["id"] for q in entry["queries"][str(phase)]]
        if ids != want:
            probs.append(f"query ids {ids} != corpus Phase {phase} queries {want}")
        want_q = {q["id"]: q for q in entry["queries"][str(phase)]}
        for q in snap["queries"]:
            if q.get("query") != want_q.get(q.get("id")):
                probs.append(f"query {q.get('id')} definition differs from corpus")
        if snap["input"].get("path") != entry["input"]["path"]:
            probs.append("input path differs from corpus")
        if snap["input"].get("sha256") != entry["input"].get("sha256"):
            probs.append("input sha256 differs from corpus")
    return probs


LIVE_REL = 1e-13  # relative tolerance between two live captures, see `diff`


# @spec CAP-12#11
def diff(a, b, path="", rel=0.0):
    """Structural diff of two JSON values; returns [(path, a, b)]. Floats are compared bitwise, or
    within relative `rel` for two live captures: PoB2 sums in `pairs()` order, which LuaJIT varies
    from run to run, so a last digit can move."""
    out = []
    if isinstance(a, dict) and isinstance(b, dict):
        for k in sorted(set(a) | set(b)):
            p = f"{path}.{k}" if path else k
            if k not in a or k not in b:
                out.append((p, a.get(k, "<absent>"), b.get(k, "<absent>")))
            else:
                out.extend(diff(a[k], b[k], p, rel))
    elif isinstance(a, list) and isinstance(b, list):
        if len(a) != len(b):
            out.append((path + ".length", len(a), len(b)))
        for i, (x, y) in enumerate(zip(a, b)):
            out.extend(diff(x, y, f"{path}[{i}]", rel))
    elif rel and isinstance(a, float) and isinstance(b, float) and abs(a - b) <= rel * max(abs(a), abs(b)):
        pass
    elif type(a) is not type(b) or (a != b) or (isinstance(a, float) and math.copysign(1, a) != math.copysign(1, b)):
        out.append((path, a, b))
    return out
