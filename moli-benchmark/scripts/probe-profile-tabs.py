#!/usr/bin/env python3
"""Compare same-profile tab concurrency under two HTTP/1.1 connection limits."""

import argparse
import asyncio
import json
import statistics
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from moli_benchmark.raw_cdp import connect_routed_raw_cdp
from moli_benchmark.target_serve import start_target_serve, stop_target_serve


class Site(ThreadingHTTPServer):
    # A small listen backlog would add a second, unrelated concurrency limit.
    request_queue_size = 64

    def __init__(self, delay_ms, script_ms):
        super().__init__(("127.0.0.1", 0), Product)
        self.delay = delay_ms / 1000
        self.script_ms = script_ms
        self.lock = threading.Lock()
        self.active = self.peak = 0


class Product(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    disable_nagle_algorithm = True

    def log_message(self, *args):
        pass

    def do_GET(self):
        if not self.path.startswith("/product/"):
            self.send_error(404)
            return
        with self.server.lock:
            self.server.active += 1
            self.server.peak = max(self.server.peak, self.server.active)
        time.sleep(self.server.delay)
        with self.server.lock:
            self.server.active -= 1
        script = ""
        if self.server.script_ms:
            script = (
                f"<script>const end = performance.now() + {self.server.script_ms};"
                "while (performance.now() < end) {}</script>"
            )
        body = (
            '<!doctype html><link rel="icon" href="data:,">'
            f'{script}<h1 id="productTitle">{self.path}</h1>'
        ).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


async def open_tab(client):
    tab = await client.command("Target.createTarget", {"url": "about:blank"})
    attached = await client.command(
        "Target.attachToTarget",
        {
            "targetId": tab.response["result"]["targetId"],
            "flatten": True,
        },
    )
    session = attached.response["result"]["sessionId"]
    await client.command("Page.enable", session_id=session)
    return session


async def navigate(client, session, url, path):
    sequence = client.current_sequence
    start = time.perf_counter()
    result = await client.command(
        "Page.navigate", {"url": url + path}, session_id=session
    )
    if error := result.response["result"].get("errorText"):
        raise RuntimeError(error)
    await client.wait_for_event(
        "Page.loadEventFired", after_sequence=sequence, session_id=session
    )
    elapsed = time.perf_counter() - start
    title = await client.command(
        "Runtime.evaluate",
        {
            "expression": "document.querySelector('#productTitle').textContent",
            "returnByValue": True,
        },
        session_id=session,
    )
    if title.response["result"]["result"].get("value") != path:
        raise RuntimeError(f"unexpected document in {session} for {path}")
    return elapsed * 1000


async def measure(endpoint, site, tabs, rounds):
    client = await connect_routed_raw_cdp(endpoint)
    try:
        sessions = [await open_tab(client) for _ in range(tabs)]
        url = f"http://127.0.0.1:{site.server_port}"
        times, waves, peaks = [], [], []
        for wave in range(rounds + 1):
            with site.lock:
                site.peak = 0
            start = time.perf_counter()
            durations = await asyncio.gather(
                *(
                    navigate(client, session, url, f"/product/{wave}/{i}")
                    for i, session in enumerate(sessions)
                )
            )
            if wave:  # Omit the first navigation and connection setup.
                waves.append((time.perf_counter() - start) * 1000)
                times.extend(durations)
                peaks.append(site.peak)
        return {
            "verified": len(times),
            "load_ms_p50": round(statistics.median(times), 1),
            "wave_ms_p50": round(statistics.median(waves), 1),
            "peak_requests": max(peaks),
        }
    finally:
        await client.close()


def run_arm(args, site, cap):
    with tempfile.TemporaryDirectory() as profile:
        flags = ("--profile-dir", profile, "--lazy")
        if cap:
            flags += ("--http-max-host-connections", str(cap))
        server = start_target_serve(
            "moli-cdp", args.moli.resolve(), 10, extra_args=flags
        )
        try:
            result = asyncio.run(measure(server.endpoint, site, args.tabs, args.rounds))
            row = {
                "host_limit": cap or "default",
                "tabs": args.tabs,
                "delay_ms": args.delay_ms,
                "script_ms": args.script_ms,
                **result,
            }
            print(json.dumps(row), flush=True)
        finally:
            stop_target_serve(server)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--moli", type=Path, required=True)
    parser.add_argument("--tabs", type=int, default=8)
    parser.add_argument("--delay-ms", type=int, default=200)
    parser.add_argument("--rounds", type=int, default=10)
    parser.add_argument(
        "--script-ms", type=int, default=0, help="Synchronous inline JS duration"
    )
    args = parser.parse_args()
    if min(args.tabs, args.rounds) < 1 or min(args.delay_ms, args.script_ms) < 0:
        parser.error(
            "tabs and rounds must be positive and durations must be nonnegative"
        )
    with Site(args.delay_ms, args.script_ms) as site:
        thread = threading.Thread(target=site.serve_forever, daemon=True)
        thread.start()
        try:
            for cap in (None, 32):
                run_arm(args, site, cap)
        finally:
            site.shutdown()
            thread.join()


if __name__ == "__main__":
    main()
