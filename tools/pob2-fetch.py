#!/usr/bin/env python3
"""pob2-fetch: opt-in URL fetcher for PoB2 build links (outside the offline Rust core).

`pob2` never opens an outbound connection (CAP-11 §2: no downloading PoB share links). This
standalone tool is the explicit opt-in: it downloads the raw build behind a build-site link
and prints the PoB2 share code (or XML) on stdout, so it can be piped into the offline binary:

    python3 tools/pob2-fetch.py https://pobb.in/AbCdEf | pob2 summary -
    python3 tools/pob2-fetch.py https://poe.ninja/poe2/pob/1a2b | pob2 export - --format xml

Supported links mirror PoB2's own import table (src/Modules/BuildSiteTools.lua):
pobb.in, poe.ninja (poe2 pob pastes), maxroll.gg/poe2/pob, poe2db.tw/pob, pastebin.com,
rentry.co. A bare share code or a direct raw URL (`--raw URL`) also works.

The download is validated before printing: a share code must be base64url text that inflates
(zlib) to XML with a `<PathOfBuilding2` root (CAP-02 §5); raw XML must have that root. HTML
pages, error bodies and oversized responses are rejected with exit status 1.

Standard library only (Python >= 3.8). `--selftest` runs offline (loopback HTTP server only).
"""
import argparse
import base64
import json
import re
import sys
import threading
import urllib.error
import urllib.parse
import urllib.request
import zlib

USER_AGENT = "pob2-fetch/0.1 (+offline pob2 companion)"
MAX_BYTES = 8 * 1024 * 1024
MAX_INFLATED_BYTES = 64 * 1024 * 1024
TIMEOUT_S = 20

# (label, link regex with one id group, raw download URL template). Order matters: first match.
SITES = [
    ("pobb.in", r"^(?:https?://)?pobb\.in/(?:pob/)?([A-Za-z0-9_-]+)(?:/raw)?/?$", "https://pobb.in/pob/{id}"),
    ("poe.ninja", r"^(?:https?://)?poe2?\.ninja/(?:poe2/)?pob/(?:raw/)?([A-Za-z0-9_-]+)/?$", "https://poe.ninja/poe2/pob/raw/{id}"),
    ("maxroll", r"^(?:https?://)?maxroll\.gg/poe2/(?:api/)?pob/([A-Za-z0-9_-]+)/?$", "https://maxroll.gg/poe2/api/pob/{id}"),
    ("poe2db", r"^(?:https?://)?poe2db\.tw/pob/([A-Za-z0-9_-]+)(?:/raw)?/?$", "https://poe2db.tw/pob/{id}/raw"),
    ("pastebin", r"^(?:https?://)?pastebin\.com/(?:raw/)?([A-Za-z0-9]+)/?$", "https://pastebin.com/raw/{id}"),
    ("rentry", r"^(?:https?://)?rentry\.co/(?:paste/)?([A-Za-z0-9_-]+)(?:/raw)?/?$", "https://rentry.co/paste/{id}/raw"),
]

# Official PoB2 `pob2://poeninja/...` download endpoints behind poe.ninja PoE2 character & profile pages.
POENINJA_CHAR_RE = re.compile(
    r"^(?:https?://)?(?:www\.)?poe\.ninja/poe2/builds/([^/?#]+)/character/([^/?#]+)/([^/?#]+)",
    re.IGNORECASE,
)
POENINJA_PROFILE_CHAR_RE = re.compile(
    r"^(?:https?://)?(?:www\.)?poe\.ninja/poe2/profile/([^/?#]+)/([^/?#]+)/character/([^/?#]+)",
    re.IGNORECASE,
)
POENINJA_POB2_PROFILE_RE = re.compile(
    r"^pob2://poeninja/profile/code/([^/?#]+)/([^/?#]+)/([^/?#]+)/?$",
    re.IGNORECASE,
)
POENINJA_POB2_OVERVIEW_RE = re.compile(
    r"^pob2://poeninja/overview/code\?(.+)$",
    re.IGNORECASE,
)
POENINJA_LEAGUE_SLUGS = {
    "conquerorsofwraeclast": "conquerors-of-wraeclast",
    "conquerorsofwraeclasthc": "conquerors-of-wraeclast-hc",
    "conquerorsofwraeclastssf": "conquerors-of-wraeclast-ssf",
    "conquerorsofwraeclasthcssf": "conquerors-of-wraeclast-hcssf",
    "standard": "standard",
    "hardcore": "hardcore",
}


class FetchError(Exception):
    """A user-facing failure (bad link, network error, body that is not a PoB2 build)."""


def _parse_poeninja_char(link):
    """Return (league_url, account, name, time_machine) for a poe.ninja PoE2 builds character URL, or None."""
    m = POENINJA_CHAR_RE.match(link.strip())
    if not m:
        return None
    league = urllib.parse.unquote(m.group(1))
    account = urllib.parse.unquote(m.group(2))
    name = urllib.parse.unquote(m.group(3))
    parsed = urllib.parse.urlparse(link.strip())
    qs = urllib.parse.parse_qs(parsed.query)
    tm = (qs.get("timemachine") or qs.get("timeMachine") or [""])[0]
    return league, account, name, tm


def _parse_poeninja_profile(link):
    """Return (account, league_url, name) for a poe.ninja profile URL or pob2://poeninja/profile/code/... URI, or None."""
    s = link.strip()
    m = POENINJA_PROFILE_CHAR_RE.match(s) or POENINJA_POB2_PROFILE_RE.match(s)
    if not m:
        return None
    return (
        urllib.parse.unquote(m.group(1)),
        urllib.parse.unquote(m.group(2)),
        urllib.parse.unquote(m.group(3)),
    )


def _poeninja_profile_url(account, league, name):
    return "https://poe.ninja/poe2/pob/raw/profile/code/%s/%s/%s" % (
        urllib.parse.quote(account, safe=""),
        urllib.parse.quote(league, safe=""),
        urllib.parse.quote(name, safe=""),
    )


def _poeninja_overview_url(overview, account, name, time_machine=""):
    params = {"account": account, "name": name, "overview": overview, "type": "exp"}
    if time_machine:
        params["timemachine"] = time_machine
    return "https://poe.ninja/poe2/pob/raw/overview/code?" + urllib.parse.urlencode(params)


def _discover_poeninja_snapshot_name(league_slug, timeout=TIMEOUT_S):
    """Query poe.ninja's open JSON `snapshot-versions` API for the hyphenated `snapshotName`."""
    api = "https://poe.ninja/poe2/api/data/snapshot-versions?" + urllib.parse.urlencode({"league": league_slug})
    req = urllib.request.Request(api, headers={"User-Agent": USER_AGENT, "Accept": "application/json"})
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            data = json.loads(resp.read(MAX_BYTES).decode("utf-8", errors="replace"))
    except Exception:
        return None
    if isinstance(data, dict):
        if data.get("snapshotName"):
            return data["snapshotName"]
        for entry in data.get("snapshotVersions") or []:
            if isinstance(entry, dict) and entry.get("snapshotName"):
                return entry["snapshotName"]
    elif isinstance(data, list):
        for entry in data:
            if isinstance(entry, dict) and entry.get("snapshotName"):
                return entry["snapshotName"]
    return None


# @spec CAP-02#5
def resolve(link):
    """Map a build-site link to (site label, raw download URL). Raises FetchError if unknown."""
    link = link.strip()
    prof = _parse_poeninja_profile(link)
    if prof:
        account, league, name = prof
        return "poe.ninja-profile", _poeninja_profile_url(account, league, name)
    m_ov = POENINJA_POB2_OVERVIEW_RE.match(link)
    if m_ov:
        return "poe.ninja-overview-uri", "https://poe.ninja/poe2/pob/raw/overview/code?" + m_ov.group(1)
    pn = _parse_poeninja_char(link)
    if pn:
        league, account, name, tm = pn
        overview = POENINJA_LEAGUE_SLUGS.get(league.lower(), league)
        return "poe.ninja-character", _poeninja_overview_url(overview, account, name, tm)
    for label, pattern, template in SITES:
        m = re.match(pattern, link)
        if m:
            return label, template.format(id=m.group(1))
    raise FetchError(
        "unsupported link %r (supported: %s, poe.ninja/poe2/profile/..., poe.ninja/poe2/builds/..., pob2://poeninja/...; or pass --raw URL)"
        % (link, ", ".join(s[0] for s in SITES))
    )


# @spec CAP-02#5
def decode_code(code):
    """CAP-02 §5 share-code decode: strip whitespace, base64url (padding optional), zlib-inflate."""
    text = re.sub(r"\s+", "", code)
    if not text or not re.fullmatch(r"[A-Za-z0-9+/_=-]+", text):
        raise FetchError("body is not a share code")
    text = text.replace("-", "+").replace("_", "/")
    text += "=" * (-len(text) % 4)
    try:
        dec = zlib.decompressobj()
        raw = dec.decompress(base64.b64decode(text, validate=True), MAX_INFLATED_BYTES + 1)
        if len(raw) > MAX_INFLATED_BYTES or dec.unconsumed_tail:
            raise FetchError("inflated share code exceeds %d bytes" % MAX_INFLATED_BYTES)
        raw += dec.flush()
        if len(raw) > MAX_INFLATED_BYTES:
            raise FetchError("inflated share code exceeds %d bytes" % MAX_INFLATED_BYTES)
        return raw.decode("utf-8")
    except (ValueError, zlib.error, UnicodeDecodeError) as e:
        raise FetchError("body is not a valid share code (%s)" % e)


# @spec CAP-02#5
def encode_code(xml):
    """CAP-02 §5 share-code encode: deflate, base64url without padding or line breaks."""
    raw = base64.b64encode(zlib.compress(xml.encode("utf-8"), 9)).decode("ascii")
    return raw.replace("+", "-").replace("/", "_").rstrip("=")


# @spec CAP-02#5
def validate(body):
    """Return the build text to print (share code or XML) or raise FetchError."""
    text = body.lstrip("﻿").strip()
    if text.startswith("<"):
        if "<PathOfBuilding2" not in text[:4096]:
            raise FetchError("body is XML/HTML without a <PathOfBuilding2> root (wrong link or an error page?)")
        return text
    xml = decode_code(text)
    if "<PathOfBuilding2" not in xml[:4096]:
        raise FetchError("share code does not inflate to a PoB2 build (PoE1 code or other XML?)")
    return re.sub(r"\s+", "", text)


# @spec CAP-02#5
def fetch_raw(url, timeout=TIMEOUT_S):
    """GET `url` and return the body as text (size-capped, UTF-8)."""
    if not re.match(r"^https?://", url):
        raise FetchError("only http(s) URLs are fetched: %r" % url)
    req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT, "Accept": "text/plain, */*"})
    parsed_host = (urllib.parse.urlparse(url).hostname or "").lower()
    opener = (
        urllib.request.build_opener(urllib.request.ProxyHandler({}))
        if parsed_host in ("127.0.0.1", "localhost", "::1")
        else None
    )
    try:
        resp_ctx = opener.open(req, timeout=timeout) if opener else urllib.request.urlopen(req, timeout=timeout)
        with resp_ctx as resp:
            data = resp.read(MAX_BYTES + 1)
    except urllib.error.HTTPError as e:
        raise FetchError("HTTP %d from %s" % (e.code, url))
    except (urllib.error.URLError, OSError) as e:
        raise FetchError("cannot fetch %s: %s" % (url, getattr(e, "reason", e)))
    if len(data) > MAX_BYTES:
        raise FetchError("response from %s exceeds %d bytes" % (url, MAX_BYTES))
    return data.decode("utf-8", errors="replace")


# @spec CAP-02#5
def fetch(link, raw=False, timeout=TIMEOUT_S):
    """Link (or bare share code) → validated build text."""
    link = link.strip()
    if raw:
        return validate(fetch_raw(link, timeout))
    if not re.match(r"^(?:(?:https?|pob2)://)?[A-Za-z0-9.-]+(?:\.[a-z]{2,})?/", link):
        return validate(link)  # a bare share code passes straight through
    label, url = resolve(link)
    if label == "poe.ninja-profile":
        try:
            return validate(fetch_raw(url, timeout))
        except FetchError:
            prof = _parse_poeninja_profile(link)
            if prof:
                account, league, name = prof
                overview = POENINJA_LEAGUE_SLUGS.get(league.lower(), league)
                return validate(fetch_raw(_poeninja_overview_url(overview, account, name), timeout))
            raise
    if label == "poe.ninja-character":
        try:
            return validate(fetch_raw(url, timeout))
        except FetchError:
            pn = _parse_poeninja_char(link)
            snap = _discover_poeninja_snapshot_name(pn[0], timeout) if pn else None
            if pn and snap:
                return validate(fetch_raw(_poeninja_overview_url(snap, pn[1], pn[2], pn[3]), timeout))
            raise
    return validate(fetch_raw(url, timeout))


def fetch_xml(link, raw=False, timeout=TIMEOUT_S):
    """Link (or bare share code / XML) → validated UTF-8 PoB2 XML string."""
    body = fetch(link, raw=raw, timeout=timeout)
    return body if body.lstrip().startswith("<") else decode_code(body)


# @spec CAP-02#5
def selftest():
    """Offline checks (link table, codec, validation, loopback fetch). Returns the failure count."""
    xml = '<?xml version="1.0" encoding="UTF-8"?>\n<PathOfBuilding2><Build level="1"/></PathOfBuilding2>'
    code = encode_code(xml)
    checks = []

    # @spec CAP-02#5
    def check(name, cond):
        checks.append((name, bool(cond)))

    # @spec CAP-02#5
    def raises(fn, *a):
        try:
            fn(*a)
        except FetchError:
            return True
        return False

    for link, want in [
        ("https://pobb.in/AbC-d_9", "https://pobb.in/pob/AbC-d_9"),
        ("pobb.in/AbC-d_9/raw", "https://pobb.in/pob/AbC-d_9"),
        ("https://pobb.in/pob/AbC", "https://pobb.in/pob/AbC"),
        ("https://poe.ninja/poe2/pob/1a2b", "https://poe.ninja/poe2/pob/raw/1a2b"),
        ("https://poe2.ninja/pob/1a2b", "https://poe.ninja/poe2/pob/raw/1a2b"),
        ("https://maxroll.gg/poe2/pob/xyz123", "https://maxroll.gg/poe2/api/pob/xyz123"),
        ("https://poe2db.tw/pob/Q1w2", "https://poe2db.tw/pob/Q1w2/raw"),
        ("https://pastebin.com/Ab12Cd", "https://pastebin.com/raw/Ab12Cd"),
        ("https://rentry.co/my-build", "https://rentry.co/paste/my-build/raw"),
    ]:
        check("resolve " + link, resolve(link)[1] == want)
    check("unknown site rejected", raises(resolve, "https://example.com/build/1"))
    check(
        "poe.ninja character page resolves to official PoB2 overview/code raw URL",
        resolve("https://poe.ninja/poe2/builds/conquerorsofwraeclast/character/Acct-1234/CharName#i=1")[1]
        == "https://poe.ninja/poe2/pob/raw/overview/code?account=Acct-1234&name=CharName&overview=conquerors-of-wraeclast&type=exp",
    )
    check(
        "poe.ninja character page preserves timeMachine param",
        resolve("https://poe.ninja/poe2/builds/conquerorsofwraeclast/character/Acct-1234/CharName?timemachine=day-3")[1]
        == "https://poe.ninja/poe2/pob/raw/overview/code?account=Acct-1234&name=CharName&overview=conquerors-of-wraeclast&type=exp&timemachine=day-3",
    )
    check(
        "poe.ninja profile character URL resolves to profile/code raw URL",
        resolve("https://poe.ninja/poe2/profile/Acct-1234/conquerorsofwraeclast/character/CharName")[1]
        == "https://poe.ninja/poe2/pob/raw/profile/code/Acct-1234/conquerorsofwraeclast/CharName",
    )
    check(
        "pob2://poeninja/profile/code URI resolves to profile/code raw URL",
        resolve("pob2://poeninja/profile/code/Acct-1234/conquerorsofwraeclast/CharName")[1]
        == "https://poe.ninja/poe2/pob/raw/profile/code/Acct-1234/conquerorsofwraeclast/CharName",
    )
    check(
        "pob2://poeninja/overview/code URI resolves to overview/code raw URL",
        resolve("pob2://poeninja/overview/code?account=Acct-1234&name=CharName&overview=conquerors-of-wraeclast")[1]
        == "https://poe.ninja/poe2/pob/raw/overview/code?account=Acct-1234&name=CharName&overview=conquerors-of-wraeclast",
    )
    check("codec round trip", decode_code(code) == xml)
    check("padded / wrapped code decodes", decode_code(code[:20] + "\n" + code[20:] + "=" * (-len(code) % 4)) == xml)
    check("code validates to itself", validate(" " + code + "\n") == code)
    check("raw XML passes", validate(xml).startswith("<?xml"))
    check("HTML page rejected", raises(validate, "<!DOCTYPE html><html><body>404</body></html>"))
    check("garbage rejected", raises(validate, "not a code!"))
    check("non-PoB2 XML code rejected", raises(validate, encode_code("<PathOfBuilding/>")))
    # Zip-bomb guard: a tiny compressed payload that inflates past MAX_INFLATED_BYTES is rejected.
    bomb_raw = base64.b64encode(zlib.compress(b"A" * (MAX_INFLATED_BYTES + 1024), 9)).decode("ascii")
    bomb_code = bomb_raw.replace("+", "-").replace("/", "_").rstrip("=")
    check("zip bomb share code rejected", raises(decode_code, bomb_code))
    check("bare code passes through fetch", fetch(code) == code)
    check("non-http raw URL rejected", raises(fetch_raw, "file:///etc/passwd"))

    # Loopback HTTP: a 200 with a code, a 404, and an HTML page.
    import http.server

    class Handler(http.server.BaseHTTPRequestHandler):
        # @spec CAP-02#5
        def do_GET(self):
            if self.path == "/code":
                body, status = code.encode(), 200
            elif self.path == "/html":
                body, status = b"<html>nope</html>", 200
            else:
                body, status = b"missing", 404
            self.send_response(status)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        # @spec CAP-02#5
        def log_message(self, *a):
            pass

    server = http.server.HTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    base = "http://127.0.0.1:%d" % server.server_address[1]
    try:
        check("loopback fetch --raw", fetch(base + "/code", raw=True, timeout=5) == code)
        check("loopback 404 is an error", raises(fetch, base + "/missing", True, 5))
        check("loopback HTML is an error", raises(fetch, base + "/html", True, 5))
    finally:
        server.shutdown()
        server.server_close()

    for name, ok in checks:
        print("%s %s" % ("ok  " if ok else "FAIL", name))
    failed = sum(1 for _, ok in checks if not ok)
    print("pob2-fetch selftest: %d passed, %d failed" % (len(checks) - failed, failed))
    return failed


# @spec CAP-02#5
def main(argv=None):
    ap = argparse.ArgumentParser(
        prog="pob2-fetch.py",
        description="Download a PoB2 build link and print its share code (or XML) on stdout. "
        "Opt-in network tool; the pob2 binary itself never goes online.",
        epilog="example: python3 tools/pob2-fetch.py https://pobb.in/AbCdEf | pob2 summary -",
    )
    ap.add_argument("link", nargs="?", help="build link (pobb.in, poe.ninja/poe2/pob, maxroll, poe2db, pastebin, rentry) or a share code")
    ap.add_argument("--raw", action="store_true", help="treat LINK as a direct raw download URL")
    ap.add_argument("--xml", action="store_true", help="decode share code and emit UTF-8 PoB2 XML")
    ap.add_argument("--out", metavar="FILE", help="write output directly as UTF-8 (avoids PowerShell UTF-16 redirection)")
    ap.add_argument("--timeout", type=float, default=TIMEOUT_S, help="network timeout in seconds (default %(default)s)")
    ap.add_argument("--resolve-only", action="store_true", help="print the raw download URL without fetching")
    ap.add_argument("--selftest", action="store_true", help="run offline self-checks and exit")
    args = ap.parse_args(argv)
    if args.selftest:
        return 1 if selftest() else 0
    if not args.link:
        ap.error("LINK is required (or --selftest)")
    try:
        if args.resolve_only:
            out_text = resolve(args.link)[1] + "\n"
        elif args.xml:
            out_text = fetch_xml(args.link, raw=args.raw, timeout=args.timeout)
        else:
            out_text = fetch(args.link, raw=args.raw, timeout=args.timeout) + "\n"
        if args.out:
            with open(args.out, "w", encoding="utf-8", newline="\n") as fh:
                fh.write(out_text)
        else:
            sys.stdout.write(out_text)
    except FetchError as e:
        print("pob2-fetch: %s" % e, file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
