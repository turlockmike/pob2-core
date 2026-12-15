#!/usr/bin/env python3
"""ggg-sync: opt-in GGG OAuth 2.0 PKCE character sync companion for `pob2-core`.

Keeps the Rust core (`pob2.exe`) 100% offline (C1) while giving CLI users and
automation scripts direct, headless character syncing without launching any UI:

    python tools/ggg-sync.py login
    python tools/ggg-sync.py list
    python tools/ggg-sync.py sync MyCharacter --into build.xml --out build.xml
    python tools/ggg-sync.py --selftest

Auth uses the app's registered GGG public PKCE OAuth client (`pobredux`,
loopback ports 49095-49097) and encrypts the session token at rest with Windows
DPAPI (`CryptProtectData`) on Windows or 0600 permissions on POSIX. Character
JSON is piped straight into `pob2.exe import-ggg -` so `<Config>`, `FullDPS`,
and minion counts are preserved via `pob2_model::merge_character_sync`.

Standard library only (Python >= 3.9).
"""
from __future__ import annotations

import argparse
import base64
import hashlib
import http.server
import json
import os
import secrets
import socketserver
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import webbrowser
from pathlib import Path
from typing import Any

CLIENT_ID = "pobredux"
SCOPES = "account:profile account:characters account:trade"
PORTS = (49095, 49096, 49097)
AUTHORIZE_URL = "https://www.pathofexile.com/oauth/authorize"
TOKEN_URL = "https://www.pathofexile.com/oauth/token"
API_BASE = "https://api.pathofexile.com"
USER_AGENT = "OAuth pobredux/0.9.6 (contact: contact@pobredux.com)"
SIGN_IN_LIFETIME_S = 7 * 24 * 60 * 60
TIMEOUT_S = 25.0

REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_POB2_EXE = REPO_ROOT / "target" / "release" / ("pob2.exe" if os.name == "nt" else "pob2")
DEFAULT_PACK = REPO_ROOT / "packs" / "poe2-1_0.pack"


def default_token_path() -> Path:
    if os.name == "nt":
        base = Path(os.environ.get("APPDATA") or (Path.home() / "AppData" / "Roaming"))
        return base / "pob2-core" / "ggg-oauth.bin"
    base = Path(os.environ.get("XDG_CONFIG_HOME") or (Path.home() / ".config"))
    return base / "pob2-core" / "ggg-oauth.json"


# ---------------------------------------------------------------------------
# DPAPI encryption at rest on Windows (stdlib ctypes only)
# ---------------------------------------------------------------------------

def _dpapi_protect(raw: bytes) -> bytes:
    if os.name != "nt":
        return raw
    import ctypes
    from ctypes import wintypes

    class DATA_BLOB(ctypes.Structure):
        _fields_ = [("cbData", wintypes.DWORD), ("pbData", ctypes.POINTER(ctypes.c_char))]

    crypt32 = ctypes.windll.crypt32
    kernel32 = ctypes.windll.kernel32
    in_buf = ctypes.create_string_buffer(raw, len(raw))
    in_blob = DATA_BLOB(len(raw), in_buf)
    out_blob = DATA_BLOB()
    if not crypt32.CryptProtectData(ctypes.byref(in_blob), "pob2-core ggg-oauth", None, None, None, 0, ctypes.byref(out_blob)):
        raise OSError("CryptProtectData failed")
    try:
        return ctypes.string_at(out_blob.pbData, out_blob.cbData)
    finally:
        kernel32.LocalFree(out_blob.pbData)


def _dpapi_unprotect(enc: bytes) -> bytes:
    if os.name != "nt":
        return enc
    import ctypes
    from ctypes import wintypes

    class DATA_BLOB(ctypes.Structure):
        _fields_ = [("cbData", wintypes.DWORD), ("pbData", ctypes.POINTER(ctypes.c_char))]

    crypt32 = ctypes.windll.crypt32
    kernel32 = ctypes.windll.kernel32
    in_buf = ctypes.create_string_buffer(enc, len(enc))
    in_blob = DATA_BLOB(len(enc), in_buf)
    out_blob = DATA_BLOB()
    if not crypt32.CryptUnprotectData(ctypes.byref(in_blob), None, None, None, None, 0, ctypes.byref(out_blob)):
        raise OSError("CryptUnprotectData failed")
    try:
        return ctypes.string_at(out_blob.pbData, out_blob.cbData)
    finally:
        kernel32.LocalFree(out_blob.pbData)


def save_session(session: dict[str, Any], path: Path | None = None) -> Path:
    p = path or default_token_path()
    p.parent.mkdir(parents=True, exist_ok=True)
    raw = json.dumps(session, separators=(",", ":")).encode("utf-8")
    blob = _dpapi_protect(raw)
    p.write_bytes(blob)
    if os.name != "nt":
        os.chmod(p, 0o600)
    return p


def load_session(path: Path | None = None) -> dict[str, Any] | None:
    p = path or default_token_path()
    if not p.exists():
        return None
    try:
        raw = _dpapi_unprotect(p.read_bytes())
        return json.loads(raw.decode("utf-8"))
    except Exception:
        return None


def clear_session(path: Path | None = None) -> None:
    p = path or default_token_path()
    try:
        p.unlink(missing_ok=True)
    except OSError:
        pass


# ---------------------------------------------------------------------------
# GGG OAuth 2.0 PKCE + API requests
# ---------------------------------------------------------------------------

def _wait_from_headers(headers: Any) -> int:
    get = lambda k: (headers.get(k) or "") if headers else ""
    wait = 0
    ra = get("Retry-After").strip()
    if ra.isdigit():
        wait = max(wait, int(ra))
    rules = [r.strip().lower() for r in get("X-Rate-Limit-Rules").split(",") if r.strip()]
    for rule in rules:
        lims = [x.strip() for x in get(f"X-Rate-Limit-{rule}").split(",") if x.strip()]
        sts = [x.strip() for x in get(f"X-Rate-Limit-{rule}-State").split(",") if x.strip()]
        for lim, st in zip(lims, sts):
            try:
                lmax, lper, _ = [int(v) for v in lim.split(":")]
                shits, _, srest = [int(v) for v in st.split(":")]
            except ValueError:
                continue
            if srest > 0:
                wait = max(wait, srest)
            elif shits >= lmax:
                wait = max(wait, lper)
    return wait


def _post_token(form_dict: dict[str, str], token_url: str = TOKEN_URL) -> dict[str, Any]:
    body = urllib.parse.urlencode(form_dict).encode("utf-8")
    req = urllib.request.Request(
        token_url,
        data=body,
        method="POST",
        headers={
            "User-Agent": USER_AGENT,
            "Content-Type": "application/x-www-form-urlencoded",
            "Accept": "application/json",
        },
    )
    try:
        with urllib.request.urlopen(req, timeout=TIMEOUT_S) as resp:
            return json.loads(resp.read().decode("utf-8"))
    except urllib.error.HTTPError as e:
        err_body = e.read().decode("utf-8", errors="replace")
        try:
            j = json.loads(err_body)
            why = j.get("error_description") or j.get("error") or err_body[:200]
        except Exception:
            why = err_body[:200]
        raise RuntimeError(f"GGG OAuth HTTP {e.code}: {why}") from e


def _session_from_tokens(tokens: dict[str, Any], earlier: dict[str, Any] | None = None) -> dict[str, Any]:
    now = int(time.time())
    return {
        "account": tokens.get("username") or (earlier or {}).get("account", ""),
        "access": tokens["access_token"],
        "refresh": tokens.get("refresh_token") or (earlier or {}).get("refresh"),
        "expires_at": now + int(tokens.get("expires_in", 3600)),
        "ends_at": (earlier or {}).get("ends_at") or (now + SIGN_IN_LIFETIME_S),
        "scope": tokens.get("scope") or (earlier or {}).get("scope", SCOPES),
    }


def login(
    *,
    client_id: str = CLIENT_ID,
    authorize_url: str = AUTHORIZE_URL,
    token_url: str = TOKEN_URL,
    token_path: Path | None = None,
    open_browser: bool = True,
    wait_s: float = 300.0,
) -> dict[str, Any]:
    verifier = secrets.token_hex(32)
    challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode("ascii")).digest()).rstrip(b"=").decode("ascii")
    csrf = secrets.token_hex(16)

    result_box: dict[str, Any] = {}
    done = threading.Event()

    class _Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, fmt: str, *args: Any) -> None:
            return

        def do_GET(self) -> None:
            parsed = urllib.parse.urlparse(self.path)
            if parsed.path != "/callback":
                self.send_response(404)
                self.end_headers()
                return
            qs = urllib.parse.parse_qs(parsed.query)
            state = (qs.get("state") or [""])[0]
            if state != csrf:
                self.send_response(400)
                self.end_headers()
                return
            if "code" in qs:
                result_box["code"] = qs["code"][0]
                msg = "Signed in to pob2-core. You can close this tab."
            else:
                result_box["error"] = (qs.get("error_description") or qs.get("error") or ["denied"])[0]
                msg = f"Sign-in failed: {result_box['error']}"
            html = f"<!doctype html><meta charset='utf-8'><title>pob2-core</title><body style='margin:0;height:100vh;display:grid;place-items:center;background:#111;color:#ddd;font:15px system-ui,sans-serif'><p>{msg}</p></body>".encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(html)))
            self.end_headers()
            self.wfile.write(html)
            done.set()

    class _ReusableTCPServer(socketserver.TCPServer):
        allow_reuse_address = True

    httpd = None
    bound_port = None
    for port in PORTS:
        try:
            httpd = _ReusableTCPServer(("127.0.0.1", port), _Handler)
            bound_port = port
            break
        except OSError:
            continue
    if httpd is None or bound_port is None:
        raise RuntimeError(f"Could not bind any OAuth loopback port in {PORTS}")

    redirect_uri = f"http://127.0.0.1:{bound_port}/callback"
    params = urllib.parse.urlencode({
        "client_id": client_id,
        "response_type": "code",
        "scope": SCOPES,
        "state": csrf,
        "redirect_uri": redirect_uri,
        "code_challenge": challenge,
        "code_challenge_method": "S256",
    })
    auth_url = f"{authorize_url}?{params}"

    t = threading.Thread(target=httpd.serve_forever, daemon=True)
    t.start()
    try:
        print(f"Authorize pob2-core in browser: {auth_url}", file=sys.stderr, flush=True)
        if open_browser:
            webbrowser.open(auth_url)
        if not done.wait(timeout=wait_s):
            raise TimeoutError(f"GGG OAuth sign-in timed out after {wait_s:.0f}s")
    finally:
        httpd.shutdown()
        httpd.server_close()

    if "error" in result_box:
        raise RuntimeError(f"GGG OAuth rejected: {result_box['error']}")

    tokens = _post_token(
        {
            "client_id": client_id,
            "grant_type": "authorization_code",
            "code": result_box["code"],
            "redirect_uri": redirect_uri,
            "scope": SCOPES,
            "code_verifier": verifier,
        },
        token_url=token_url,
    )
    session = _session_from_tokens(tokens)
    saved_to = save_session(session, token_path)
    return {"ok": True, "account": session["account"], "ends_at": session["ends_at"], "token_path": str(saved_to)}


def get_valid_access_token(
    *,
    client_id: str = CLIENT_ID,
    token_url: str = TOKEN_URL,
    token_path: Path | None = None,
    force_refresh: bool = False,
) -> str:
    env_tok = os.environ.get("POB2_GGG_TOKEN", "").strip()
    if env_tok and not force_refresh:
        return env_tok
    session = load_session(token_path)
    if not session:
        raise RuntimeError("Not signed in. Run `python tools/ggg-sync.py login` once.")
    if not force_refresh and int(session.get("expires_at", 0)) > int(time.time()) + 60:
        return session["access"]
    refresh = session.get("refresh")
    if not refresh:
        clear_session(token_path)
        raise RuntimeError("GGG OAuth session expired (no refresh token). Run `python tools/ggg-sync.py login`.")
    tokens = _post_token(
        {
            "client_id": client_id,
            "grant_type": "refresh_token",
            "refresh_token": refresh,
        },
        token_url=token_url,
    )
    updated = _session_from_tokens(tokens, earlier=session)
    save_session(updated, token_path)
    return updated["access"]


def api_get(
    path: str,
    *,
    api_base: str = API_BASE,
    client_id: str = CLIENT_ID,
    token_url: str = TOKEN_URL,
    token_path: Path | None = None,
) -> dict[str, Any]:
    url = f"{api_base}{path}"
    renewed = False
    while True:
        tok = get_valid_access_token(
            client_id=client_id,
            token_url=token_url,
            token_path=token_path,
            force_refresh=renewed,
        )
        req = urllib.request.Request(
            url,
            headers={
                "User-Agent": USER_AGENT,
                "Authorization": f"Bearer {tok}",
                "Accept": "application/json",
            },
        )
        try:
            opener = urllib.request.build_opener(urllib.request.ProxyHandler({})) if url.startswith("http://127.0.0.1") else urllib.request.build_opener()
            with opener.open(req, timeout=TIMEOUT_S) as resp:
                return json.loads(resp.read().decode("utf-8"))
        except urllib.error.HTTPError as e:
            if e.code == 401 and not renewed:
                if os.environ.get("POB2_GGG_TOKEN", "").strip():
                    raise RuntimeError("GGG API returned HTTP 401 for POB2_GGG_TOKEN (token expired or invalid; unset POB2_GGG_TOKEN or refresh it)") from e
                renewed = True
                continue
            if e.code == 429:
                wait = max(1, _wait_from_headers(e.headers))
                raise RuntimeError(f"GGG API rate-limited (HTTP 429); retry after {wait}s") from e
            body = e.read().decode("utf-8", errors="replace")
            raise RuntimeError(f"GGG API HTTP {e.code} on {path}: {body[:240]}") from e


def list_characters(*, api_base: str = API_BASE, token_path: Path | None = None) -> list[dict[str, Any]]:
    data = api_get("/character/poe2", api_base=api_base, token_path=token_path)
    return list(data.get("characters") or [])


def fetch_character_json(name: str, *, api_base: str = API_BASE, token_path: Path | None = None) -> dict[str, Any]:
    enc = urllib.parse.quote(name.strip(), safe="")
    data = api_get(f"/character/poe2/{enc}", api_base=api_base, token_path=token_path)
    char = data.get("character")
    if not isinstance(char, dict):
        raise RuntimeError(f"GGG API returned no character object for {name!r}")
    return char


def sync_character_to_xml(
    name: str,
    *,
    into_xml: Path | None = None,
    out_xml: Path | None = None,
    pob2_exe: Path = DEFAULT_POB2_EXE,
    pack: Path = DEFAULT_PACK,
    api_base: str = API_BASE,
    token_path: Path | None = None,
) -> dict[str, Any]:
    char_obj = fetch_character_json(name, api_base=api_base, token_path=token_path)
    char_json = json.dumps(char_obj)
    cmd = [str(pob2_exe), "import-ggg", "-", "--pack", str(pack)]
    if into_xml and into_xml.exists():
        cmd.extend(["--into", str(into_xml)])
    if out_xml:
        cmd.extend(["--out", str(out_xml)])
    proc = subprocess.run(cmd, input=char_json, text=True, capture_output=True, timeout=60)
    if proc.returncode != 0:
        raise RuntimeError(f"pob2 import-ggg failed ({proc.returncode}): {(proc.stdout + proc.stderr).strip()[:400]}")
    res = json.loads(proc.stdout)
    res["source_character"] = char_obj.get("name", name)
    return res


def selftest() -> int:
    """Offline loopback selftest (DPAPI roundtrip + mock GGG API -> pob2.exe import-ggg)."""
    import tempfile

    failures = 0
    with tempfile.TemporaryDirectory() as td:
        td_p = Path(td)
        tok_p = td_p / "session.bin"
        sample_sess = {
            "account": "test#1234",
            "access": "mock-access-token",
            "refresh": "mock-refresh-token",
            "expires_at": int(time.time()) + 3600,
            "ends_at": int(time.time()) + 86400,
            "scope": SCOPES,
        }
        save_session(sample_sess, tok_p)
        loaded = load_session(tok_p)
        if loaded != sample_sess:
            print("FAIL: session encrypt/decrypt roundtrip", file=sys.stderr)
            failures += 1

        mock_char = {
            "character": {
                "name": "selftest_minion",
                "realm": "poe2",
                "class": "Infernalist",
                "league": "Conquerors of Wraeclast",
                "level": 84,
                "experience": 0,
                "equipment": [],
                "inventory": [],
                "skills": [],
                "passives": {"hashes": []},
            }
        }

        class _MockApi(http.server.BaseHTTPRequestHandler):
            def log_message(self, fmt: str, *args: Any) -> None:
                return

            def do_GET(self) -> None:
                if self.headers.get("Authorization") != "Bearer mock-access-token":
                    self.send_response(401)
                    self.end_headers()
                    return
                body = json.dumps(mock_char).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        srv = socketserver.TCPServer(("127.0.0.1", 0), _MockApi)
        port = srv.server_address[1]
        th = threading.Thread(target=srv.serve_forever, daemon=True)
        th.start()
        try:
            existing_xml = td_p / "existing.xml"
            existing_xml.write_text(
                '<?xml version="1.0" encoding="UTF-8"?>\n'
                '<PathOfBuilding2><Build level="83" className="Witch" ascendClassName="Infernalist"/>'
                '<Config activeConfigSet="1"><ConfigSet id="1" title="Default">'
                '<Input name="conditionEnemyArmourBroken" boolean="true"/>'
                '</ConfigSet></Config></PathOfBuilding2>',
                encoding="utf-8",
            )
            out_xml = td_p / "synced.xml"
            if DEFAULT_POB2_EXE.exists() and DEFAULT_PACK.exists():
                res = sync_character_to_xml(
                    "selftest_minion",
                    into_xml=existing_xml,
                    out_xml=out_xml,
                    api_base=f"http://127.0.0.1:{port}",
                    token_path=tok_p,
                )
                xml_out = out_xml.read_text(encoding="utf-8")
                if not (res.get("merged") and res.get("level") == 84 and "conditionEnemyArmourBroken" in xml_out):
                    print(f"FAIL: sync merge mismatch: {res}", file=sys.stderr)
                    failures += 1
            else:
                got = fetch_character_json("selftest_minion", api_base=f"http://127.0.0.1:{port}", token_path=tok_p)
                if got.get("level") != 84:
                    print(f"FAIL: fetch mismatch: {got}", file=sys.stderr)
                    failures += 1
        finally:
            srv.shutdown()
            srv.server_close()

    if failures == 0:
        print(json.dumps({"ok": True, "selftest": "passed"}))
        return 0
    return 1


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="GGG OAuth 2.0 PKCE character sync companion for pob2-core")
    ap.add_argument("--selftest", action="store_true", help="Run offline loopback selftest")
    sub = ap.add_subparsers(dest="cmd")

    pl = sub.add_parser("login", help="Sign in to pathofexile.com via OAuth 2.0 PKCE (valid 7 days w/ auto-refresh)")
    pl.add_argument("--no-browser", action="store_true")

    sub.add_parser("status", help="Show current sign-in status (account and expiry)")
    sub.add_parser("logout", help="Clear stored GGG OAuth session")
    sub.add_parser("list", help="List PoE2 characters on the signed-in account")

    ps = sub.add_parser("sync", help="Fetch live GGG character JSON and merge into PoB2 XML via pob2.exe import-ggg")
    ps.add_argument("character", nargs="?", default=None, help="Character name (optional if --into XML has <Import lastCharacterName=.../>)")
    ps.add_argument("--into", help="Existing PoB2 XML whose Config & minion counts should be preserved")
    ps.add_argument("--out", help="Output PoB2 XML path (defaults to --into if given)")
    ps.add_argument("--pob2", default=str(DEFAULT_POB2_EXE))
    ps.add_argument("--pack", default=str(DEFAULT_PACK))

    pf = sub.add_parser("fetch", help="Fetch raw GGG character JSON to stdout")
    pf.add_argument("character")

    args = ap.parse_args(argv)
    if args.selftest:
        return selftest()
    if args.cmd == "login":
        print(json.dumps(login(open_browser=not args.no_browser), indent=2))
        return 0
    if args.cmd == "status":
        s = load_session()
        if not s:
            print(json.dumps({"signed_in": False}))
        else:
            print(json.dumps({
                "signed_in": True,
                "account": s.get("account"),
                "expires_in_s": max(0, int(s.get("expires_at", 0)) - int(time.time())),
                "ends_in_days": round(max(0, int(s.get("ends_at", 0)) - int(time.time())) / 86400, 2),
            }, indent=2))
        return 0
    if args.cmd == "logout":
        clear_session()
        print(json.dumps({"ok": True, "signed_in": False}))
        return 0
    if args.cmd == "list":
        chars = list_characters()
        print(json.dumps([{"name": c.get("name"), "league": c.get("league"), "class": c.get("class"), "level": c.get("level")} for c in chars], indent=2))
        return 0
    if args.cmd == "fetch":
        print(json.dumps(fetch_character_json(args.character), indent=2))
        return 0
    if args.cmd == "sync":
        into_p = Path(args.into) if args.into else None
        out_p = Path(args.out) if args.out else into_p
        char_name = args.character
        if not char_name and into_p and into_p.exists():
            import xml.etree.ElementTree as ET
            root = ET.fromstring(into_p.read_text(encoding="utf-8"))
            imp = root.find("./Import")
            if imp is not None:
                raw_cn = (imp.attrib.get("lastCharacterName") or "").strip()
                # Handle "account - char" display strings or bare char names
                char_name = raw_cn.split(" - ")[-1].strip() if raw_cn else None
        if not char_name:
            raise SystemExit("ggg-sync: provide CHARACTER or --into XML with <Import lastCharacterName=.../>")
        res = sync_character_to_xml(
            char_name,
            into_xml=into_p,
            out_xml=out_p,
            pob2_exe=Path(args.pob2),
            pack=Path(args.pack),
        )
        print(json.dumps(res, indent=2))
        return 0
    ap.print_help()
    return 2


if __name__ == "__main__":
    raise SystemExit(main())
