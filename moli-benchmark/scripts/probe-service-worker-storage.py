#!/usr/bin/env python3
"""Measure fresh browser processes opening profiles with dormant Service Workers."""
from argparse import ArgumentParser
from contextlib import closing
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import sqlite3
import statistics
import subprocess
import tempfile
import threading
import time


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        body = b"<!doctype html><title>Service Worker storage probe</title>"
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


def sample(binary, profile, url):
    metrics = dict(peak_kib=0, wchar=0, write_bytes=0)
    with tempfile.TemporaryFile() as output:
        start = time.monotonic()
        browser = subprocess.Popen(
            [binary, "fetch", url, "--profile-dir", profile, "--http-no-proxy", "*",
             "--eval", "({ok:true})"],
            stdout=output, stderr=output,
        )
        proc = Path("/proc") / str(browser.pid)
        while browser.poll() is None:
            try:
                status = (proc / "status").read_text().splitlines()
                for line in status:
                    if line.startswith("VmHWM:"):
                        metrics["peak_kib"] = max(metrics["peak_kib"], int(line.split()[1]))
                        break
                counts = dict(line.split(":") for line in (proc / "io").read_text().splitlines())
                for key in ("wchar", "write_bytes"):
                    metrics[key] = max(metrics[key], int(counts[key]))
            except (FileNotFoundError, PermissionError, ProcessLookupError):
                pass
            if time.monotonic() - start > 100:
                browser.kill()
                browser.wait()
                raise RuntimeError("Service Worker startup probe exceeded 100 seconds")
            time.sleep(0.005)
        output.seek(0)
        text = output.read().decode().strip()
        if browser.returncode:
            raise RuntimeError(text)
        detail = json.loads(text.splitlines()[-1])
    return dict(detail, **metrics, wall_ms=round((time.monotonic() - start) * 1000, 2),
                profile_bytes=sum(file.stat().st_size for file in profile.rglob("*") if file.is_file()))


IMPORTS = [f"script-{part}.js" for part in range(12)]
WORKER_SCRIPT = (
    "importScripts(" + ", ".join(json.dumps(name) for name in IMPORTS) + ");\n"
    "self.addEventListener('fetch', () => {});\n"
).encode()
IMPORTED_SCRIPT = b"// Installed dependency\n"


def script_row(version_id, name, url, body):
    digest = hashlib.sha256(body).hexdigest()
    return {
        "version_id": version_id,
        "name": name,
        "request_url": url,
        "digest": digest,
        "properties": json.dumps({
            "requestUrl": url,
            "finalUrl": url,
            "kind": "javascript",
            "status": 200,
            "headers": [["content-type", list(b"text/javascript")]],
            "bodyLen": len(body),
            "bodySha256": digest,
            "responseTimeMs": 1536660123456,
            "mimeType": "text/javascript",
        }, separators=(",", ":")),
        "body": body,
    }


def seed(profile, count):
    path = profile / "partitions/default/service-worker-resources.sqlite"
    options = json.dumps({
        "update_via_cache": "imports",
        "navigation_preload_state": {"enabled": False, "headerValue": "true"},
        "last_update_check_time_ms": 1536660123456,
    }, separators=(",", ":"))
    with closing(sqlite3.connect(path.resolve().as_uri() + "?mode=rw", uri=True)) as db:
        db.execute("PRAGMA foreign_keys=ON")
        with db:
            for version_id in range(1, count + 1):
                origin = f"https://worker-{version_id}.example"
                scope = origin + "/app/"
                storage_key = f"storage-key:v1;origin={origin};top-level-site={origin}"
                url = scope + "sw.js"
                db.execute(
                    "INSERT INTO registrations (storage_key, scope_url, options) VALUES (?, ?, ?)",
                    (storage_key, scope, options),
                )
                properties = json.dumps({
                    "script_url": url,
                    "script_kind": "classic",
                    "fetch_handler_existence": "exists",
                    "fetch_handler_type": "empty-fetch-handler",
                }, separators=(",", ":"))
                db.execute(
                    "INSERT INTO versions (storage_key, scope_url, version_id, slot, properties) "
                    "VALUES (?, ?, ?, 'active', ?)",
                    (storage_key, scope, version_id, properties),
                )
                scripts = [script_row(version_id, "", url, WORKER_SCRIPT)]
                scripts.extend(
                    script_row(version_id, scope + name, scope + name, IMPORTED_SCRIPT)
                    for name in IMPORTS
                )
                db.executemany(
                    "INSERT INTO script_resources "
                    "(version_id, name, request_url, digest, properties, body) "
                    "VALUES (:version_id, :name, :request_url, :digest, :properties, :body)",
                    scripts,
                )
    return path.stat().st_size


def main():
    parser = ArgumentParser()
    parser.add_argument("binary", type=Path)
    parser.add_argument("root", type=Path, help="directory on the filesystem being measured")
    parser.add_argument("--counts", type=int, nargs="+", default=[100, 1000, 10000])
    parser.add_argument("--iterations", type=int, default=3)
    options = parser.parse_args()
    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        server_thread = threading.Thread(target=server.serve_forever, daemon=True)
        server_thread.start()
        url = f"http://127.0.0.1:{server.server_port}/"
        for count in options.counts:
            with tempfile.TemporaryDirectory(dir=options.root, prefix="moli-sw-storage-") as root:
                profile = Path(root)
                assert sample(options.binary.resolve(), profile, url)["ok"]
                size = seed(profile, count)
                results = [sample(options.binary.resolve(), profile, url)
                           for _ in range(options.iterations)]
                assert all(result["ok"] for result in results)
                keys = ("wall_ms", "peak_kib", "wchar", "write_bytes")
                medians = {key: statistics.median(result[key] for result in results) for key in keys}
                print(json.dumps(dict(medians, count=count, script_db_bytes=size,
                                      stage="startup-median")), flush=True)
        server.shutdown()


if __name__ == "__main__":
    main()
