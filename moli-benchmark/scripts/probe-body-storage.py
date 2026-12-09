#!/usr/bin/env python3
"""Measure Linux RSS and write volume for native HTTP body consumers."""

from argparse import ArgumentParser
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import statistics
import subprocess
import tempfile
import threading
import time

CHUNK = b"N" * (64 * 1024)
READ_STREAM = """
async function read(stream) {
    const reader = stream.getReader();
    let total = 0;
    for (;;) {
        const {value, done} = await reader.read();
        if (done) return total;
        if (value[0] !== 78 || value.at(-1) !== 78) throw Error("wrong bytes");
        total += value.length;
    }
}
"""
READ_BLOB = """
async function check(blob) {
    const first = new Uint8Array(await blob.slice(0, 1).arrayBuffer());
    const last = new Uint8Array(await blob.slice(-1).arrayBuffer());
    if (first[0] !== 78 || last[0] !== 78) throw Error("wrong Blob bytes");
    return blob.size;
}
"""
CASES = {
    "fetch-stream": READ_STREAM + """
        const response = await fetch("/payload");
        return await read(response.body);
    """,
    "fetch-clone": READ_STREAM + READ_BLOB + """
        const response = await fetch("/payload");
        const originalStream = response.body;
        const clone = response.clone();
        if (!originalStream.locked || response.body === originalStream || response.bodyUsed) {
            throw Error("clone did not replace and lock the original stream");
        }
        const consumed = await read(response.body);
        const retained = await check(await clone.blob());
        if (consumed !== retained) throw Error("clone length mismatch");
        return retained;
    """,
    "fetch-cancel-branch": READ_STREAM + """
        const response = await fetch("/payload");
        const clone = response.clone();
        let settled = false;
        const cancel = response.body.cancel().then(() => { settled = true; });
        await new Promise(resolve => setTimeout(resolve, 10));
        if (settled) throw Error("one branch canceled the shared source");
        const total = await read(clone.body);
        await cancel;
        return total;
    """,
    "fetch-arraybuffer": """
        const bytes = new Uint8Array(await (await fetch("/payload")).arrayBuffer());
        if (bytes[0] !== 78 || bytes.at(-1) !== 78) throw Error("wrong bytes");
        return bytes.byteLength;
    """,
    "xhr-arraybuffer": """
        const body = await new Promise((resolve, reject) => {
            const xhr = new XMLHttpRequest();
            xhr.open("GET", "/payload");
            xhr.responseType = "arraybuffer";
            xhr.onload = () => resolve(xhr.response);
            xhr.onerror = reject;
            xhr.send();
        });
        const bytes = new Uint8Array(body);
        if (bytes[0] !== 78 || bytes.at(-1) !== 78) throw Error("wrong XHR bytes");
        return bytes.byteLength;
    """,
    "xhr-blob": READ_BLOB + """
        const body = await new Promise((resolve, reject) => {
            const xhr = new XMLHttpRequest();
            xhr.open("GET", "/payload");
            xhr.responseType = "blob";
            xhr.onload = () => resolve(xhr.response);
            xhr.onerror = reject;
            xhr.send();
        });
        return await check(body);
    """,
    "file-upload": READ_BLOB + """
        const body = await (await fetch("/payload")).blob();
        const file = new File([body], "body.bin");
        const uploaded = await fetch("/upload", {method: "POST", body: file});
        const expected = await check(file);
        if (Number(await uploaded.text()) !== expected) throw Error("upload length mismatch");
        return expected;
    """,
}


class LocalBodyServer(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def send_head(self, content_type, size):
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(size))
        self.end_headers()

    def do_GET(self):
        if self.path != "/payload":
            html = b"<!doctype html><title> Body accounting </title>"
            self.send_head("text/html", len(html))
            self.wfile.write(html)
            return
        total = self.server.total
        self.send_head("application/octet-stream", total)
        for offset in range(0, total, len(CHUNK)):
            self.wfile.write(CHUNK[:min(total - offset, len(CHUNK))])

    def do_POST(self):
        remaining = int(self.headers["Content-Length"])
        size = remaining
        while remaining:
            chunk = self.rfile.read(min(remaining, len(CHUNK)))
            if not chunk or chunk != CHUNK[:len(chunk)]:
                self.send_error(400, "Invalid upload bytes")
                return
            remaining -= len(chunk)
        reply = str(size).encode("ascii")
        self.send_head("text/plain", len(reply))
        self.wfile.write(reply)

    def log_message(self, *_):
        pass


def sample(binary, root, server, expression, argv=(), expected_total=None):
    url = f"http://127.0.0.1:{server.server_port}/"
    command = [str(binary), "fetch", url, "--http-no-proxy", "*",
               "--eval", f"(async () => {{ {expression} }})()", *argv]
    start = time.monotonic()
    peak_kib = physical_writes = logical_writes = 0
    with tempfile.TemporaryFile(dir=root) as output:
        browser = subprocess.Popen(command, stdout=output, stderr=output,
                                   env={**os.environ, "TMPDIR": str(root.resolve())})
        proc = Path("/proc") / str(browser.pid)
        try:
            while browser.poll() is None:
                try:
                    status = (proc / "status").read_text()
                    peak = next(int(line.split()[1]) for line in status.splitlines()
                                if line.startswith("VmHWM:"))
                    counts = dict(line.split(":", 1) for line in
                                  (proc / "io").read_text().splitlines())
                    peak_kib = max(peak_kib, peak)
                    physical_writes = max(physical_writes, int(counts["write_bytes"]))
                    logical_writes = max(logical_writes, int(counts["wchar"]))
                except (FileNotFoundError, ProcessLookupError, PermissionError, StopIteration):
                    pass
                if time.monotonic() - start > 100:
                    raise RuntimeError("Body probe exceeded 100 seconds")
                time.sleep(0.005)
        finally:
            if browser.poll() is None:
                browser.kill()
                browser.wait()
        output.seek(0)
        lines = output.read().decode().strip().splitlines()
    if browser.returncode != 0:
        raise RuntimeError("\n".join(lines))
    expected = server.total if expected_total is None else expected_total
    assert json.loads(lines[-1]) == expected, lines
    return dict(peak_kib=peak_kib, write_bytes=physical_writes, wchar=logical_writes,
                elapsed_ms=round((time.monotonic() - start) * 1000, 3))


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("disk", type=Path)
    parser.add_argument("--size-mib", nargs="+", type=int, default=[8, 64])
    parser.add_argument("--case", nargs="+", choices=CASES, default=list(CASES))
    parser.add_argument("--runs", type=int, default=3)
    args = parser.parse_args()
    with ThreadingHTTPServer(("127.0.0.1", 0), LocalBodyServer) as server:
        server.daemon_threads = True
        threading.Thread(target=server.serve_forever, daemon=True).start()
        for size in args.size_mib:
            server.total = size * 1024 * 1024
            for case in args.case:
                observations = [sample(args.binary.resolve(), args.disk, server, CASES[case])
                                for _ in range(args.runs)]
                median = {key: statistics.median(row[key] for row in observations)
                          for key in observations[0]}
                print(json.dumps(dict(median, case=case, size_mib=size)), flush=True)
        server.shutdown()


if __name__ == "__main__":
    main()
