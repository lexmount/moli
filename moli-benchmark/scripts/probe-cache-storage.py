#!/usr/bin/env python3
"""Measure a streamed Cache.put and read operations in fresh browser profiles on Linux."""
from argparse import ArgumentParser
from collections import defaultdict
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import shutil
import statistics
import subprocess
import tempfile
import threading
import time

WRITE = r"""(async () => {
    const cache = await caches.open("probe");
    const start = performance.now();
    const chunkSize = 64 * 1024;
    for (let entry = 0; entry < 4; ++entry) {
        let remaining = BODY_SIZE;
        const body = new ReadableStream({
            pull(controller) {
                if (!remaining) { controller.close(); return; }
                const chunk = new Uint8Array(Math.min(remaining, chunkSize));
                chunk.fill(65 + entry);
                remaining -= chunk.length;
                controller.enqueue(chunk);
            }
        });
        await cache.put("/cache/" + entry, new Response(body));
    }
    return {durationMs: performance.now() - start};
})()"""
METADATA = r"""(async () => {
    const start = performance.now();
    const cache = await caches.open("probe");
    const keys = await cache.keys();
    const selected = await cache.match("/cache/2");
    const all = await cache.matchAll();
    if (keys.length !== 4 || !selected || all.length !== 4) {
        throw new Error("Missing persisted cache entries");
    }
    return {durationMs: performance.now() - start};
})()"""
READ = r"""(async () => {
    const cache = await caches.open("probe");
    const start = performance.now();
    const response = await cache.match("/cache/2");
    const reader = response.body.getReader();
    let total = 0;
    for (;;) {
        const {value, done} = await reader.read();
        if (done) break;
        if (!value.length || value[0] !== 67 || value[value.length - 1] !== 67) {
            throw new Error("Incorrect stored bytes");
        }
        total += value.length;
    }
    if (total !== BODY_SIZE) throw new Error("Incorrect stored length");
    return {durationMs: performance.now() - start, total};
})()"""


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        content = b"<!doctype html><title>CacheStorage probe</title>"
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(content)))
        self.end_headers()
        self.wfile.write(content)

    def log_message(self, *_):
        pass


def profile_size(root):
    return sum(file.stat().st_size for file in root.rglob("*") if file.is_file())


def sample(binary, root, url, script):
    peak, write_bytes, peak_chars = 0, 0, 0
    with tempfile.TemporaryFile() as output:
        start = time.monotonic()
        browser = subprocess.Popen(
            [binary, "fetch", url, "--profile-dir", root, "--http-no-proxy", "*", "--eval", script],
            stdout=output, stderr=output,
        )
        while browser.poll() is None:
            try:
                status = Path(f"/proc/{browser.pid}/status").read_text()
                measured = next(int(line.split()[1]) for line in status.splitlines()
                                if line.startswith("VmHWM:"))
                peak = max(peak, measured)
                io = Path(f"/proc/{browser.pid}/io").read_text()
                counts = dict(line.split(":") for line in io.splitlines())
                write_bytes = max(write_bytes, int(counts["write_bytes"]))
                peak_chars = max(peak_chars, int(counts["wchar"]))
            except (FileNotFoundError, PermissionError, ProcessLookupError, StopIteration):
                pass
            if time.monotonic() - start > 100:
                browser.kill()
                browser.wait()
                raise RuntimeError("Cache operation exceeded 100 seconds")
            time.sleep(0.005)
        output.seek(0)
        lines = output.read().decode().strip().splitlines()
        if browser.returncode:
            raise RuntimeError("\n".join(lines))
        detail = json.loads(lines[-1])
    return dict(detail, wall_ms=round((time.monotonic() - start) * 1000, 2),
                peak_kib=peak, write_bytes=write_bytes, wchar=peak_chars,
                profile_bytes=profile_size(root))


def main():
    parser = ArgumentParser()
    parser.add_argument("binary", type=Path)
    parser.add_argument("--size-mib", nargs="+", type=int, default=[1, 8])
    parser.add_argument("--iterations", type=int, default=3)
    parser.add_argument("--root", type=Path)
    args = parser.parse_args()
    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        server_thread = threading.Thread(target=server.serve_forever, daemon=True)
        server_thread.start()
        url = f"http://127.0.0.1:{server.server_port}/"
        samples = defaultdict(list)
        for size in args.size_mib:
            for iteration in range(1, args.iterations + 1):
                root = Path(tempfile.mkdtemp(prefix="moli-cache-probe-", dir=args.root))
                try:
                    for stage, script in [("write", WRITE), ("metadata", METADATA), ("read", READ)]:
                        result = sample(args.binary.resolve(), root, url,
                                        script.replace("BODY_SIZE", str(size * 1024 * 1024)))
                        samples[(size, stage)].append(result)
                        print(json.dumps(dict(result, entry_mib=size, stage=stage, iteration=iteration)),
                              flush=True)
                finally:
                    shutil.rmtree(root)
        for (size, stage), results in samples.items():
            summary = {key: statistics.median(values) for key, values in
                       ((key, [result[key] for result in results]) for key in results[0])}
            print(json.dumps(dict(summary, entry_mib=size, stage=stage, statistic="median")), flush=True)
        server.shutdown()


if __name__ == "__main__":
    main()
