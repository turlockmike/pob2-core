#!/usr/bin/env python3
"""get-pack: download and SHA-256 verify the prebuilt PoE2 1.0 Data Pack (`packs/poe2-1_0.pack`).

Standard library only (Python >= 3.8). Usage:
    python3 tools/get-pack.py
    python3 tools/get-pack.py --out packs/poe2-1_0.pack --force
    python3 tools/get-pack.py --selftest

Exit code 3 means the release does not have the pack (HTTP 404): it was never published for this
revision. Build it from an installed game instead: `cargo run --release -p pob2-ggpk -- build-pack`.
"""
import argparse
import hashlib
import http.server
import os
import pathlib
import shutil
import sys
import tempfile
import threading
import urllib.error
import urllib.request

DEFAULT_URL = "https://github.com/turlockmike/pob2-core/releases/download/pack-1.0.1/poe2-1_0.pack"
DEFAULT_SHA256 = "43bba75d9df545cd64acc15079589c4cd05992626299ef9d34648456388b179e"
MAGIC = b"POB2PACK"
TIMEOUT_S = 60
CHUNK_BYTES = 256 * 1024
USER_AGENT = "pob2-get-pack/0.1"
EXIT_NOT_PUBLISHED = 3


class NotPublished(RuntimeError):
    """The release has no such pack (HTTP 404)."""


# @spec CAP-11#10.3
def repo_root():
    """Return the repository root containing `tools/get-pack.py`."""
    return pathlib.Path(__file__).resolve().parent.parent


# @spec CAP-11#10.3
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


# @spec CAP-11#10.3
def check_magic(path):
    """Verify the file begins with the `POB2PACK` container magic."""
    with open(path, "rb") as f:
        hdr = f.read(len(MAGIC))
    if hdr != MAGIC:
        raise RuntimeError(f"{path} is not a pob2 Data Pack (expected {MAGIC!r} header, got {hdr!r})")


# @spec CAP-11#10.3
def download_pack(url, out_path, expected_sha256=DEFAULT_SHA256, force=False, timeout=TIMEOUT_S, quiet=False):
    """Download `url` atomically to `out_path`, verifying magic header and optional SHA-256."""
    out = pathlib.Path(out_path)
    want = expected_sha256.strip().lower() if expected_sha256 else None
    if want in ("", "none", "skip"):
        want = None

    if out.is_file() and not force and want is not None:
        existing = sha256_file(out)
        if existing == want:
            check_magic(out)
            if not quiet:
                print(f"ok: {out} already matches sha256 {want[:16]}... ({out.stat().st_size / 1_048_576:.2f} MB)")
            return out

    if not (url.startswith("https://") or url.startswith("http://")):
        raise RuntimeError(f"only http(s) URLs are supported: {url!r}")

    out.parent.mkdir(parents=True, exist_ok=True)
    req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    fd, tmp_name = tempfile.mkstemp(prefix=".get-pack-", suffix=".tmp", dir=str(out.parent))
    os.close(fd)
    tmp = pathlib.Path(tmp_name)

    try:
        if not quiet:
            print(f"downloading {url} -> {out}")
        h = hashlib.sha256()
        total = None
        written = 0
        next_report = 1024 * 1024
        with urllib.request.urlopen(req, timeout=timeout) as resp, open(tmp, "wb") as dst:
            cl = resp.headers.get("Content-Length")
            if cl and cl.isdigit():
                total = int(cl)
            while True:
                chunk = resp.read(CHUNK_BYTES)
                if not chunk:
                    break
                dst.write(chunk)
                h.update(chunk)
                written += len(chunk)
                if not quiet and written >= next_report:
                    if total:
                        pct = (written / total) * 100.0
                        print(f"  {written / 1_048_576:.1f} / {total / 1_048_576:.1f} MB ({pct:.0f}%)", flush=True)
                    else:
                        print(f"  {written / 1_048_576:.1f} MB", flush=True)
                    next_report += 2 * 1024 * 1024

        got = h.hexdigest()
        check_magic(tmp)
        if want is not None and got != want:
            raise RuntimeError(f"SHA-256 mismatch: expected {want}, got {got}")
        os.replace(tmp, out)
        if not quiet:
            print(f"ok: wrote {out} ({written / 1_048_576:.2f} MB, sha256={got[:16]}...)")
        return out
    except urllib.error.HTTPError as e:
        if e.code == 404:
            raise NotPublished(f"{url} is not published (HTTP 404); build the pack with `cargo run --release -p pob2-ggpk -- build-pack`") from e
        raise RuntimeError(f"HTTP {e.code} downloading {url}") from e
    except (urllib.error.URLError, OSError) as e:
        raise RuntimeError(f"download failed for {url}: {getattr(e, 'reason', e)}") from e
    finally:
        if tmp.exists():
            tmp.unlink()


# @spec CAP-11#10.3
def selftest():
    """Offline loopback HTTP self-test (no external network access)."""
    payload = MAGIC + b"\x02\x00\x00\x00" + b"test-pack-payload" * 32
    payload_sha = hashlib.sha256(payload).hexdigest()
    checks = []

    # @spec CAP-11#10.3
    def check(name, cond):
        checks.append((name, bool(cond)))

    class Handler(http.server.BaseHTTPRequestHandler):
        # @spec CAP-11#10.3
        def do_GET(self):
            if self.path == "/good.pack":
                body, status = payload, 200
            elif self.path == "/badmagic.pack":
                body, status = b"NOTAPACK", 200
            else:
                body, status = b"missing", 404
            self.send_response(status)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        # @spec CAP-11#10.3
        def log_message(self, *a):
            pass

    server = http.server.HTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{server.server_address[1]}"
    tmp_dir = pathlib.Path(tempfile.mkdtemp(prefix="pob2-get-pack-test-"))
    try:
        dest = tmp_dir / "poe2-1_0.pack"
        download_pack(base + "/good.pack", dest, expected_sha256=payload_sha, timeout=5, quiet=True)
        check("downloads valid pack and matches sha256", dest.read_bytes() == payload)
        download_pack(base + "/missing", dest, expected_sha256=payload_sha, timeout=5, quiet=True)
        check("skips download when existing file matches sha256", dest.read_bytes() == payload)

        bad_hash_err = False
        try:
            download_pack(base + "/good.pack", tmp_dir / "bad_hash.pack", expected_sha256="0" * 64, timeout=5, quiet=True)
        except RuntimeError:
            bad_hash_err = True
        check("rejects SHA-256 mismatch", bad_hash_err)

        bad_magic_err = False
        try:
            download_pack(base + "/badmagic.pack", tmp_dir / "bad_magic.pack", expected_sha256=None, timeout=5, quiet=True)
        except RuntimeError:
            bad_magic_err = True
        check("rejects non-POB2PACK payload", bad_magic_err)

        not_published = False
        try:
            download_pack(base + "/missing", tmp_dir / "missing.pack", expected_sha256=None, timeout=5, quiet=True)
        except NotPublished:
            not_published = True
        check("tells an unpublished pack from other failures", not_published and not (tmp_dir / "missing.pack").exists())
    finally:
        server.shutdown()
        server.server_close()
        shutil.rmtree(tmp_dir, ignore_errors=True)

    for name, ok in checks:
        print(f"{'ok  ' if ok else 'FAIL'} {name}")
    failed = sum(1 for _, ok in checks if not ok)
    print(f"get-pack selftest: {len(checks) - failed} passed, {failed} failed")
    return failed


# @spec CAP-11#10.3
def main(argv=None):
    ap = argparse.ArgumentParser(
        prog="get-pack.py",
        description="Download and verify packs/poe2-1_0.pack from GitHub Releases.",
    )
    ap.add_argument("--url", default=DEFAULT_URL, help="pack download URL")
    ap.add_argument(
        "--sha256",
        default=DEFAULT_SHA256,
        help="expected SHA-256 hex digest (pass 'skip' to disable hash check)",
    )
    ap.add_argument(
        "--out",
        default=str(repo_root() / "packs" / "poe2-1_0.pack"),
        help="output path (default: packs/poe2-1_0.pack)",
    )
    ap.add_argument("--force", action="store_true", help="re-download even if existing file matches")
    ap.add_argument("--selftest", action="store_true", help="run offline loopback checks and exit")
    args = ap.parse_args(argv)
    if args.selftest:
        return 1 if selftest() else 0
    try:
        sha = None if args.url != DEFAULT_URL and args.sha256 == DEFAULT_SHA256 else args.sha256
        download_pack(args.url, args.out, expected_sha256=sha, force=args.force)
    except RuntimeError as e:
        print(f"get-pack: {e}", file=sys.stderr)
        return EXIT_NOT_PUBLISHED if isinstance(e, NotPublished) else 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
