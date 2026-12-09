#!/usr/bin/env python3
"""Measure fresh browser processes opening profiles with dormant Service Workers."""
from argparse import ArgumentParser
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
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


def script_resource(url):
    return {
        "requestUrl": url,
        "finalUrl": url,
        "kind": "javascript",
        "status": 200,
        "headers": [["content-type", list(b"text/javascript")]],
        "bodyLen": 64 * 1024,
        "bodySha256": "0" * 64,
        "responseTimeMs": 1536660123456,
        "mimeType": "text/javascript",
    }


def seed(profile, count):
    partition = profile / "partitions/default"
    partition.mkdir(parents=True, exist_ok=True)
    file = partition / "service-worker-resources.json"
    with file.open("w") as stream:
        stream.write('{"version":2,"registrations":{')
        for index in range(count):
            if index:
                stream.write(",")
            scope = f"https://worker-{index}.example/app/"
            url = scope + "sw.js"
            stream.write(json.dumps(scope) + ":")
            json.dump({
                "scopeUrl": scope,
                "scriptUrl": url,
                "scriptKind": "classic",
                "updateViaCache": "imports",
                "lifecycleState": "activated",
                "fetchHandlerExistence": "exists",
                "fetchHandlerType": "not-skippable",
                "mainScriptResource": script_resource(url),
                "importedScriptResources": {
                    resource: script_resource(resource)
                    for resource in (f"{scope}script-{part}.js" for part in range(12))
                },
            }, stream, separators=(",", ":"))
        stream.write("}}")
    return file.stat().st_size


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
                size = seed(profile, count)
                first = sample(options.binary.resolve(), profile, url)
                results = [sample(options.binary.resolve(), profile, url)
                           for _ in range(options.iterations)]
                assert first["ok"]
                print(json.dumps(dict(first, count=count, legacy_input_bytes=size, stage="first")),
                      flush=True)
                assert all(result["ok"] for result in results)
                keys = ("wall_ms", "peak_kib", "wchar", "write_bytes")
                medians = {key: statistics.median(result[key] for result in results) for key in keys}
                print(json.dumps(dict(medians, count=count, legacy_input_bytes=size, stage="subsequent-median")), flush=True)
        server.shutdown()


if __name__ == "__main__":
    main()
