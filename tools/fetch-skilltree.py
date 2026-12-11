#!/usr/bin/env python3
"""fetch-skilltree: download and SHA-256 verify GGG's poe2-skilltree-export data.json.

Standard library only (Python >= 3.8). Usage:
    python3 tools/fetch-skilltree.py
    python3 tools/fetch-skilltree.py --tag 1.0.0 --out packs/poe2-skilltree-1.0.0.json
    python3 tools/fetch-skilltree.py --selftest
"""
import argparse
import hashlib
import http.server
import json
import os
import pathlib
import shutil
import sys
import tempfile
import threading
import urllib.error
import urllib.request

DEFAULT_TAG = "1.0.0"
DEFAULT_SHA256 = "765bcfa6f95d7361d8f0dbd820a38b32fe0a02ecf616bfbac75eba4b8e0f5966"
URL_TEMPLATE = "https://raw.githubusercontent.com/grindinggear/poe2-skilltree-export/{tag}/data.json"
TIMEOUT_S = 60
CHUNK_BYTES = 256 * 1024
USER_AGENT = "pob2-fetch-skilltree/0.1"


def repo_root():
    """Return the repository root containing `tools/fetch-skilltree.py`."""
    return pathlib.Path(__file__).resolve().parent.parent


def sha256_file(path):
    """Compute lowercase hex SHA-256 of a file."""
    h = hashlib.sha256()
    with open(path, "rb") as f:
        while True:
            chunk = f.read(CHUNK_BYTES)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def check_skilltree_json(path):
    """Verify the file is a valid JSON object containing expected poe2-skilltree-export keys."""
    try:
        with open(path, "rb") as f:
            doc = json.load(f)
    except Exception as e:
        raise RuntimeError(f"{path} is not valid JSON: {e}") from e
    if not isinstance(doc, dict) or not all(k in doc for k in ("classes", "groups", "nodes")):
        raise RuntimeError(f"{path} is not a poe2-skilltree-export JSON (missing classes/groups/nodes)")


def download_skilltree(url, out_path, expected_sha256=DEFAULT_SHA256, force=False, timeout=TIMEOUT_S, quiet=False):
    """Download `url` atomically to `out_path`, verifying JSON structure and optional SHA-256."""
    out = pathlib.Path(out_path)
    want = expected_sha256.strip().lower() if expected_sha256 else None
    if want in ("", "none", "skip"):
        want = None

    if out.is_file() and not force and want is not None:
        existing = sha256_file(out)
        if existing == want:
            check_skilltree_json(out)
            if not quiet:
                print(f"ok: {out} already matches sha256 {want[:16]}... ({out.stat().st_size / 1_048_576:.2f} MB)")
            return out

    if not (url.startswith("https://") or url.startswith("http://")):
        raise RuntimeError(f"only http(s) URLs are supported: {url!r}")

    out.parent.mkdir(parents=True, exist_ok=True)
    req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    fd, tmp_name = tempfile.mkstemp(prefix=".fetch-skilltree-", suffix=".tmp", dir=str(out.parent))
    os.close(fd)
    tmp = pathlib.Path(tmp_name)

    try:
        if not quiet:
            print(f"downloading {url} -> {out}")
        h = hashlib.sha256()
        written = 0
        with urllib.request.urlopen(req, timeout=timeout) as resp, open(tmp, "wb") as dst:
            while True:
                chunk = resp.read(CHUNK_BYTES)
                if not chunk:
                    break
                dst.write(chunk)
                h.update(chunk)
                written += len(chunk)

        got = h.hexdigest()
        check_skilltree_json(tmp)
        if want is not None and got != want:
            raise RuntimeError(f"SHA-256 mismatch: expected {want}, got {got}")
        os.replace(tmp, out)
        if not quiet:
            print(f"ok: wrote {out} ({written / 1_048_576:.2f} MB, sha256={got[:16]}...)")
        return out
    except urllib.error.HTTPError as e:
        raise RuntimeError(f"HTTP {e.code} downloading {url}") from e
    except (urllib.error.URLError, OSError) as e:
        raise RuntimeError(f"download failed for {url}: {getattr(e, 'reason', e)}") from e
    finally:
        if tmp.exists():
            tmp.unlink()


def selftest():
    """Offline loopback HTTP self-test (no external network access)."""
    payload = json.dumps({"classes": [], "groups": {}, "nodes": {}}).encode("utf-8")
    payload_sha = hashlib.sha256(payload).hexdigest()
    checks = []

    def check(name, cond):
        checks.append((name, bool(cond)))

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            if self.path == "/data.json":
                body, status = payload, 200
            elif self.path == "/bad.json":
                body, status = b'{"hello":"world"}', 200
            else:
                body, status = b"missing", 404
            self.send_response(status)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *a):
            pass

    server = http.server.HTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{server.server_address[1]}"
    tmp_dir = pathlib.Path(tempfile.mkdtemp(prefix="pob2-fetch-skilltree-test-"))
    try:
        dest = tmp_dir / "data.json"
        download_skilltree(base + "/data.json", dest, expected_sha256=payload_sha, timeout=5, quiet=True)
        check("downloads valid skilltree JSON and matches sha256", dest.read_bytes() == payload)
        download_skilltree(base + "/missing", dest, expected_sha256=payload_sha, timeout=5, quiet=True)
        check("skips download when existing file matches sha256", dest.read_bytes() == payload)

        bad_hash_err = False
        try:
            download_skilltree(base + "/data.json", tmp_dir / "bad_hash.json", expected_sha256="0" * 64, timeout=5, quiet=True)
        except RuntimeError:
            bad_hash_err = True
        check("rejects SHA-256 mismatch", bad_hash_err)

        bad_json_err = False
        try:
            download_skilltree(base + "/bad.json", tmp_dir / "bad.json", expected_sha256=None, timeout=5, quiet=True)
        except RuntimeError:
            bad_json_err = True
        check("rejects non-skilltree JSON payload", bad_json_err)
    finally:
        server.shutdown()
        server.server_close()
        shutil.rmtree(tmp_dir, ignore_errors=True)

    for name, ok in checks:
        print(f"{'ok  ' if ok else 'FAIL'} {name}")
    failed = sum(1 for _, ok in checks if not ok)
    print(f"fetch-skilltree selftest: {len(checks) - failed} passed, {failed} failed")
    return failed


def main(argv=None):
    ap = argparse.ArgumentParser(
        prog="fetch-skilltree.py",
        description="Download and verify GGG poe2-skilltree-export data.json.",
    )
    ap.add_argument("--tag", default=DEFAULT_TAG, help=f"git tag or branch (default: {DEFAULT_TAG})")
    ap.add_argument("--url", default=None, help="override download URL")
    ap.add_argument(
        "--sha256",
        default=DEFAULT_SHA256,
        help="expected SHA-256 hex digest (pass 'skip' to disable hash check)",
    )
    ap.add_argument(
        "--out",
        default=None,
        help="output path (default: packs/poe2-skilltree-<tag>.json)",
    )
    ap.add_argument("--force", action="store_true", help="re-download even if existing file matches")
    ap.add_argument("--selftest", action="store_true", help="run offline loopback checks and exit")
    args = ap.parse_args(argv)
    if args.selftest:
        return 1 if selftest() else 0
    url = args.url or URL_TEMPLATE.format(tag=args.tag)
    out = args.out or str(repo_root() / "packs" / f"poe2-skilltree-{args.tag}.json")
    sha = None if (args.url is not None or args.tag != DEFAULT_TAG) and args.sha256 == DEFAULT_SHA256 else args.sha256
    try:
        download_skilltree(url, out, expected_sha256=sha, force=args.force)
    except RuntimeError as e:
        print(f"fetch-skilltree: {e}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
