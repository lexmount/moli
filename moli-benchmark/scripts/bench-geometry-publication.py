#!/usr/bin/env python3
"""Measure incremental screen publication through independent Realtime CDP servers on Linux.

cargo build --release -p moli -p moli-layout --features moli-layout/projection-bench
uv run --project moli-benchmark --locked python moli-benchmark/scripts/bench-geometry-publication.py \
    --binary target/release/moli --output /tmp/geometry --cpu 0 1 2 3

The control forces full projection in a separate process of the same binary.
Use --baseline PATH to compare a direct parent build with normal scheduling
instead. Timings use an uninstrumented server pair. The separate profile logs
include nested frames and non-additive timings. A CDP screenshot includes PNG
encoding and transport. Animation samples measure rAF cadence.

Use --phases diff to check both histories against a cold target at each step.
The history scene also checks offsets saved while a scroll box is absent.
Use --suite density --density-size 50000 --phases profile timing to measure
the density curve for a larger tree. Ratios refer to percentage-width rows.
"""

import argparse
import asyncio
import base64
import hashlib
import json
import os
import platform
import re
import statistics
import struct
import time
from collections import Counter
from contextlib import AsyncExitStack, asynccontextmanager
from pathlib import Path

from moli_benchmark.config import clear_proxy_env, reserve_port
from moli_benchmark.raw_cdp import connect_raw_cdp
from moli_benchmark.serve import probe_url

JS = Path(__file__).with_name("geometry_publication.js").read_text()
WIDTHS = list(range(180, 253, 8))
MICRO = ("sibling", "fixed", "percent", "move", "density")
PAGES = ("list", "table", "svg", "iframe")
FORCE = "MOLI_FORCE_FULL_PROJECTION"
PROFILE = "MOLI_CPU_PROFILE"


def trace(log, start):
    with log.open("rb") as stream:
        stream.seek(start)
        lines = re.sub(r"\x1b\[[0-9;]*m", "", stream.read().decode(errors="replace"))
    events = []
    for line in lines.splitlines():
        if not re.search(r'stage="(layout_|screen_|image_capture|paint_fragment_profile)', line):
            continue
        # A tracing span prefixes some events with layout{measurement=3}: .
        # Preserve its identifier just like the explicit publication field.
        fields = re.findall(r"\b(\w+)=(.*?)(?= \w+=|\}: |$)", line)
        events.append({k: int(v) if v.isdecimal() else v.strip('"') for k, v in fields})
    return events


class Browser:
    def __init__(self, client, log, pid):
        self.client = client
        self.log = log
        self.pid = pid
        self.session = None

    async def call(self, method, **params):
        session = None if method.startswith("Target.") else self.session
        ident = await self.client.send(method, params, session_id=session)
        reply, _ = await self.client.recv_until_id(ident, method=method, timeout=120)
        return reply["result"]

    async def evaluate(self, expression):
        result = await self.call(
            "Runtime.evaluate", expression=expression, returnByValue=True, awaitPromise=True
        )
        if "exceptionDetails" in result:
            raise RuntimeError(result["exceptionDetails"])
        return result["result"].get("value")

    async def js(self, task, **params):
        arg = json.dumps({**self.case, **params}, separators=(",", ":"))
        return await self.evaluate(f'({JS})("{task}",{arg})')

    @asynccontextmanager
    async def page(self, case, state=None):
        self.case = case
        target = (await self.call("Target.createTarget", url="about:blank"))["targetId"]
        try:
            attached = await self.call("Target.attachToTarget", targetId=target, flatten=True)
            self.session = attached["sessionId"]
            await self.call(
                "Emulation.setDeviceMetricsOverride", width=450, height=200, deviceScaleFactor=1, mobile=False
            )
            await self.js("load", state=state)
            yield self
        finally:
            await self.call("Target.closeTarget", targetId=target)
            self.session = None

    async def ready(self):
        for _ in range(200):
            if await self.evaluate(
                "!document.querySelector('iframe') || "
                "!!document.querySelector('iframe').contentDocument?.getElementById('tile')"
            ):
                return
            await asyncio.sleep(0.025)
        raise TimeoutError("iframe not ready")

    async def capture(self):
        result = await self.call("Page.captureScreenshot", format="png")
        png = base64.b64decode(result["data"])
        if struct.unpack_from(">II", png, 16) != (450, 200):
            raise ValueError("Expected a 450 x 200 screenshot")
        return png

    def memory(self):
        status = Path(f"/proc/{self.pid}/status").read_text()
        return {k: int(v) for k, v in re.findall(r"^(VmRSS|VmHWM):\s+(\d+) kB", status, re.MULTILINE)}


@asynccontextmanager
async def launch(binary, log, profile=False, force=False):
    env = clear_proxy_env(os.environ)
    for key, enabled in ((PROFILE, profile), (FORCE, force)):
        env.pop(key, None)
        if enabled:
            env[key] = "1"
    with reserve_port() as port, log.open("wb") as out:
        endpoint = f"http://127.0.0.1:{port.port}"
        port.release_socket()
        process = await asyncio.create_subprocess_exec(
            str(binary),
            "serve",
            "--realtime",
            "--host",
            "127.0.0.1",
            "--port",
            str(port.port),
            "--timeout",
            "120",
            env=env,
            stdout=out,
            stderr=asyncio.subprocess.STDOUT,
        )
        try:
            deadline = time.monotonic() + 20
            while not probe_url(endpoint + "/json/version"):
                if process.returncode is not None or time.monotonic() >= deadline:
                    raise RuntimeError(f"Server did not start, see {log}")
                await asyncio.sleep(0.025)
            client = await connect_raw_cdp(endpoint)
            try:
                yield Browser(client, log, process.pid)
            finally:
                await client.websocket.close()
        finally:
            if process.returncode is None:
                process.terminate()
                try:
                    await asyncio.wait_for(process.wait(), timeout=4)
                except TimeoutError:
                    process.kill()
                    await process.wait()


def check(case, widths, values):
    kind, count = case["kind"], case["count"]
    for width, row in zip(widths, values, strict=True):
        if kind in MICRO:
            moving = kind == "move"
            relative = kind == "percent" or (
                kind == "density" and count * case["density"] / 100 >= count - 0.5
            )
            expected = [
                width,
                40 if moving else (width + 1) // 2 if relative else 32,
                width - 80 if moving else 0,
                0 if kind == "sibling" else max(72, count) if moving else count,
            ]
            if kind == "density":
                expected.append((width + 1) // 2 if count * case["density"] / 100 >= 0.5 else 32)
            if row[: len(expected)] != expected:
                raise AssertionError((case, row, expected))
        elif row[0] != width:
            raise AssertionError((case, width, row))
        if len(row) > 5 and row[4] != row[5]:
            raise AssertionError(("stale repeated read", case, width, row))


def workloads(args):
    for n in args.sizes:
        for kind in ("sibling", "fixed", "percent", "move"):
            if "micro" in args.suite:
                yield f"{kind}-{n}", "layout", {"kind": kind, "count": n}
        if "read" in args.suite:
            yield f"read-move-{n}", "read", {"kind": "move", "count": n}
        if "animation" in args.suite:
            yield f"animation-move-{n}", "animate", {"kind": "move", "count": n}
    if "read" in args.suite:
        yield "read-deep", "read", {"kind": "deep", "count": args.density_size}
    if "density" in args.suite:
        for ratio in args.density:
            case = {"kind": "density", "count": args.density_size, "density": ratio}
            yield f"density-{args.density_size}-{ratio}", "layout", case
    if "pages" in args.suite:
        for kind in PAGES:
            yield f"read-{kind}", "read", {"kind": kind, "count": args.page_size}


async def update(browser, task, widths, profile):
    start = browser.log.stat().st_size
    result = await browser.js(task, widths=widths)
    if profile:
        result["events"] = trace(browser.log, start)
    if task != "animate":
        check(browser.case, widths, result["values"])
    else:
        result["elapsed_ms"] = sum(result["frame_ms"])
    return result


async def check_control(args, binary):
    # A regular release build ignores the switch. Reject accidental A/A runs
    # even when the caller selected only the uninstrumented timing phase.
    async with (
        launch(binary, args.output / "check.log", profile=True, force=True) as browser,
        browser.page({"kind": "sibling", "count": 100}),
    ):
        result = await update(browser, "layout", [155, 180, 188], True)
    if not any(e.get("path") == "forced" for e in result["events"]):
        raise ValueError("Full projection control unavailable. Build with moli-layout/projection-bench.")


def profile_summary(events):
    # Do not sum inclusive parent events with embedded frame work.
    result = {}
    for stage in (
        "layout_pass",
        "layout_retained_scan",
        "layout_numeric_styles",
        "layout_retained_numeric",
        "layout_numeric_writes",
        "layout_overflow",
        "layout_changes",
        "layout_publication",
        "layout_retained_paint",
        "screen_publication",
        "screen_measured",
        "screen_retention",
        "screen_commit",
        "layout_read",
    ):
        rows = [e for e in events if e.get("stage") == stage]
        if not rows:
            continue
        totals = {
            key: sum(row[key] for row in rows)
            for key in rows[0]
            if key not in {"measurement", "document", "revision"}
            and all(isinstance(row.get(key), int) for row in rows)
        }
        totals["samples"] = len(rows)
        for key in ("path", "reason", "operation"):
            if key in rows[0]:
                totals[key] = Counter(row[key] for row in rows)
        result[stage] = totals
    return result


def paired(samples):
    def summarize(a, b):
        differences = [round(y - x, 5) for x, y in zip(a, b, strict=True)]
        return {
            "control": round(statistics.median(a), 5),
            "candidate": round(statistics.median(b), 5),
            "delta": round(statistics.median(differences), 5),
            "paired_deltas": differences,
        }

    metrics = {}
    for metric in ("elapsed_ms", "capture_ms", "first", "repeat", "batch", "hit"):
        if metric in samples[0][-1]:
            results = [[s[metric] for s in series if metric in s] for series in samples]
        elif samples[0][0].get("samples", {}).get(metric):
            results = [[sum(s["samples"][metric]) for s in series] for series in samples]
        else:
            continue
        metrics[metric] = summarize(*results)
    return metrics


async def measure(args, browsers, name, task, case, profile):
    async with AsyncExitStack() as stack:
        initial, samples = [], [[], []]
        for browser in browsers:
            await stack.enter_async_context(browser.page(dict(case, batch=args.batch)))
            await browser.ready()
            initial.append(
                {
                    key: await update(browser, "layout", [width], profile)
                    for key, width in (("initial", 155), ("first_edit", 180), ("next_edit", 188))
                }
            )
            await update(browser, task, WIDTHS, False)
        for index in range(1 if profile else args.pairs):
            pictures = []
            for lane in (0, 1) if index % 2 == 0 else (1, 0):
                browser = browsers[lane]
                sample = await update(browser, task, WIDTHS, profile)
                if task != "layout" or profile or index == args.pairs - 1:
                    start = browser.log.stat().st_size
                    started = time.perf_counter()
                    png = await browser.capture()
                    sample["capture_ms"] = (time.perf_counter() - started) * 1000
                    if profile:
                        sample["capture_events"] = trace(browser.log, start)
                    sample["sha256"] = hashlib.sha256(png).hexdigest()
                    pictures.append(png)
                sample["memory_kib"] = browser.memory()
                samples[lane].append(sample)
            if samples[0][-1].get("values") != samples[1][-1].get("values"):
                raise AssertionError((name, index, samples[0][-1]["values"], samples[1][-1]["values"]))
            if pictures and pictures[0] != pictures[1]:
                raise AssertionError((name, index, "screenshot differs"))
        if profile and case["kind"] != "iframe":
            for lane in samples:
                lane[0]["totals"] = profile_summary(lane[0]["events"])
        if profile and case["kind"] in MICRO and task != "animate":
            for lane in samples:
                passes = [
                    e
                    for e in lane[0]["events"]
                    if e.get("stage") == "layout_pass" and e.get("reason") == "SynchronousGeometry"
                ]
                if len(passes) != len(WIDTHS):
                    raise ValueError((name, len(passes), "unexpected synchronous pass count"))
                ids = [
                    [e["measurement"] for e in lane[0]["events"] if e["stage"] == stage]
                    for stage in ("layout_publication", "screen_publication")
                ]
                if ids[0] != ids[1] or (ids[0] and len(set(ids[0])) != len(WIDTHS)):
                    raise ValueError((name, ids, "unmatched layout and screen publications"))
        return {"case": case, "task": task, "initial": initial, "samples": samples, "ms": paired(samples)}


async def inspect(browser):
    await browser.ready()
    geometry = await browser.js("inspect")
    image = await browser.capture()
    if geometry != await browser.js("inspect") or image != await browser.capture():
        raise AssertionError((browser.case, "geometry or pixels changed during paint"))
    return geometry, image


def publications(browser, start):
    return [event for event in trace(browser.log, start) if event["stage"] == "layout_publication"]


async def compare(args, browsers, kind, size):
    case = {"kind": kind, "count": size, "widths": WIDTHS}
    output = []
    async with AsyncExitStack() as stack:
        for browser in browsers[:2]:
            await stack.enter_async_context(browser.page(case))
        step = 0
        while True:
            results = []
            paths = []
            for browser in browsers[:2]:
                start = browser.log.stat().st_size
                steps = await browser.js("edit", step=step)
                results.append(await inspect(browser))
                paths.append(publications(browser, start))
            state = await browsers[1].js("state")
            async with browsers[2].page(case, state) as cold:
                results.append(await inspect(cold))
            if not results[0] == results[1] == results[2]:
                base = args.output / f"{kind}-{step}"
                for label, (geometry, png) in zip(("control", "candidate", "cold"), results):
                    Path(f"{base}-{label}.png").write_bytes(png)
                    Path(f"{base}-{label}.json").write_text(json.dumps(geometry, indent=2))
                raise AssertionError((kind, step, "geometry, hit or pixel mismatch", str(base)))
            output.append({"sha256": hashlib.sha256(results[0][1]).hexdigest(), "paths": paths})
            if step == steps:
                return output
            step += 1


async def run(args):
    binary = args.binary.resolve()
    control = (args.baseline or binary).resolve()
    args.output.mkdir(parents=True, exist_ok=False)
    metadata = {
        "cpu": sorted(os.sched_getaffinity(0)),
        "platform": platform.platform(),
        "options": vars(args),
        "force_full": args.baseline is None,
        "widths": WIDTHS,
    }
    for lane, path in [("control", control), ("candidate", binary)]:
        with path.open("rb") as stream:
            metadata[lane] = {"path": path, "sha256": hashlib.file_digest(stream, "sha256").hexdigest()}
    (args.output / "environment.json").write_text(json.dumps(metadata, default=str, indent=2))
    if not args.baseline:
        await check_control(args, binary)
    for phase in ("profile", "timing", "diff"):
        if phase not in args.phases:
            continue
        profile = phase != "timing"
        async with AsyncExitStack() as stack:
            browsers = []
            paths = [control, binary, binary] if phase == "diff" else [control, binary]
            for lane, exe in enumerate(paths):
                server = launch(
                    exe, args.output / f"{phase}-{lane}.log", profile, force=not args.baseline and lane == 0
                )
                browsers.append(await stack.enter_async_context(server))
            if "versions" not in metadata:
                metadata["versions"] = [await b.call("Browser.getVersion") for b in browsers[:2]]
                (args.output / "environment.json").write_text(json.dumps(metadata, default=str, indent=2))
            if phase == "diff":
                for kind in args.scenes:
                    for size in args.sizes if kind == "move" else [args.page_size]:
                        name = f"{kind}-{size}" if kind == "move" else kind
                        result = await compare(args, browsers, kind, size)
                        print(phase, name, len(result), "matched", flush=True)
                        (args.output / f"diff-{name}.json").write_text(json.dumps(result))
            else:
                for name, task, case in workloads(args):
                    result = await measure(args, browsers, name, task, case, profile)
                    (args.output / f"{phase}-{name}.json").write_text(json.dumps(result, indent=2))
                    print(phase, name, result["ms"]["elapsed_ms"], flush=True)


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--output", required=True, type=Path, help="New results directory")
    parser.add_argument("--cpu", type=int, nargs="+")
    parser.add_argument("--sizes", type=int, nargs="+", default=[100, 5_000, 50_000])
    parser.add_argument("--density-size", type=int, default=5_000)
    parser.add_argument(
        "--density", type=float, nargs="+", default=[1, 25, 45, 49, 50, 51, 55, 59, 60, 61, 75, 95]
    )
    parser.add_argument("--page-size", type=int, default=250)
    parser.add_argument("--batch", type=int, default=256)
    parser.add_argument("--pairs", type=int, default=6)
    phases = ["profile", "timing", "diff"]
    suites = ["micro", "density", "read", "animation", "pages"]
    scenes = [
        "fixed",
        "percent",
        "wrap",
        "branches",
        "scroll",
        "history",
        "embedded",
        "move",
        "translate",
        "deep",
        *PAGES,
    ]
    parser.add_argument("--phases", choices=phases, nargs="+", default=phases)
    parser.add_argument("--suite", choices=suites, nargs="+", default=suites)
    parser.add_argument("--scenes", choices=scenes, nargs="+", default=scenes)
    args = parser.parse_args()
    if min(*args.sizes, args.batch, args.page_size, args.density_size, args.pairs) <= 0:
        parser.error("sizes and pair count must be positive")
    if not all(0 <= ratio <= 100 for ratio in args.density):
        parser.error("density must be in [0, 100]")
    if args.cpu:
        os.sched_setaffinity(0, args.cpu)
    asyncio.run(run(args))


if __name__ == "__main__":
    main()
