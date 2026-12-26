"""Paired Linux release-binary probe for static NodeList costs over CDP."""

from __future__ import annotations

import argparse
import asyncio
import base64
import hashlib
import json
import os
import platform
import random
import resource
import subprocess
import sys
import time
from contextlib import asynccontextmanager
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from moli_benchmark.raw_cdp import connect_raw_cdp
from moli_benchmark.target_serve import start_target_serve, stop_target_serve

FIXTURE = Path(__file__).with_suffix(".js").read_text()
# One move iteration produces four records per observer. Width refers to
# the nonempty list. Attribute changes produce two empty lists per record.
# scenario: (kind, width, read, observers, iterations)
CASES = {
    "unobserved": ("move", 2, "unread", 0, 2000),
    "attr-empty": ("attr", 1, "length", 1, 4000),
    "single": ("move", 1, "edges", 1, 1000),
    "pair-unread": ("move", 2, "unread", 1, 1000),
    "pair-length": ("move", 2, "length", 1, 1000),
    "pair-index": ("move", 2, "edges", 1, 1000),
    "pair-fanout": ("move", 2, "edges", 4, 250),
    "eight-all": ("move", 8, "all", 1, 400),
    "wide-length": ("move", 64, "length", 1, 100),
    "direct-callback": ("direct", 1, "edges", 1, 500),
    "single-callback": ("callback", 1, "edges", 1, 500),
    "pair-callback": ("callback", 2, "edges", 1, 500),
    "reuse-single-index": ("reuse", 1, "index", 1, 80000),
    "reuse-single-item": ("reuse", 1, "item", 1, 50000),
    "reuse-pair-length": ("reuse", 2, "length", 1, 180000),
    "reuse-pair-index": ("reuse", 2, "index", 1, 80000),
    "reuse-pair-item": ("reuse", 2, "item", 1, 50000),
    "reuse-query-index": ("reuse", 1001, "index", 0, 80000),
    "reuse-query-item": ("reuse", 1001, "item", 0, 50000),
    "cached-pair": ("cached-pair", 2, "edges", 1, 40000),
    "cached-query": ("cached", 1001, "all", 0, 50),
    "live": ("live", 128, "length", 0, 10000),
    "query-1000": ("query", 1000, "length", 0, 20),
    "query-1001": ("query", 1001, "length", 0, 200),
    "query-8192": ("query", 8192, "length", 0, 25),
    "query-iterate": ("query", 1001, "all", 0, 40),
    "app-unobserved": ("app", 32, "length", 0, 30),
    "app-observed": ("app", 32, "length", 1, 30),
}


class Browser:
    def __init__(self, client, pid):
        self.client = client
        self.pid = pid
        self.session = None

    def clock(self):
        # Linux process clock (CPUCLOCK_SCHED) for every thread in this server.
        return time.perf_counter_ns(), time.clock_gettime_ns((~self.pid << 3) | 2)

    def elapsed(self, start):
        wall, cpu = self.clock()
        return {"wall_ms": (wall - start[0]) / 1e6, "cpu_ms": (cpu - start[1]) / 1e6}

    async def command(self, method, params=None):
        session = None if method.startswith("Target.") else self.session
        ident = await self.client.send(method, params, session_id=session)
        reply, messages = await self.client.recv_until_id(ident, timeout=60)
        for message in messages:
            if message.get("method") == "Runtime.exceptionThrown":
                raise RuntimeError(message)
        return reply["result"]

    async def evaluate(self, source):
        result = await self.command(
            "Runtime.evaluate",
            {
                "expression": source,
                "returnByValue": True,
                "awaitPromise": True,
            },
        )
        if "exceptionDetails" in result:
            raise RuntimeError(result)
        return result["result"].get("value")

    @asynccontextmanager
    async def page(self, case):
        kind, width, read, observers, _ = case
        config = dict(kind=kind, width=width, read=read, observers=observers)
        target = (await self.command("Target.createTarget", {"url": "about:blank"}))["targetId"]
        try:
            attach = await self.command("Target.attachToTarget", {"targetId": target, "flatten": True})
            self.session = attach["sessionId"]
            await self.command("Runtime.enable")
            if await self.evaluate(f"({FIXTURE})({json.dumps(config)})") is not True:
                raise RuntimeError("fixture setup failed")
            yield
        finally:
            self.session = None
            await self.command("Target.closeTarget", {"targetId": target})
            targets = (await self.command("Target.getTargets"))["targetInfos"]
            if any(t["targetId"] == target for t in targets):
                raise RuntimeError(f"target {target} survived close")

    async def batch(self, count):
        start = self.clock()
        value = await self.evaluate(f"run({count})")
        return {**self.elapsed(start), "value": value}


@asynccontextmanager
async def server(binary, cpus, mode):
    # Pin before spawn so runtime and renderer threads inherit the same set.
    original = os.sched_getaffinity(0)
    try:
        os.sched_setaffinity(0, cpus)
        handle = start_target_serve("moli", binary, 30, extra_args=(mode, "--timeout", "60"))
    finally:
        os.sched_setaffinity(0, original)
    try:
        client = await connect_raw_cdp(handle.endpoint)
        try:
            yield Browser(client, handle.process.pid)
        finally:
            await client.websocket.close()
    finally:
        result = stop_target_serve(handle)
        if not result["cleanup_complete"] or result["errors"]:
            raise RuntimeError(result)


async def timing(browser, name, scale):
    case = CASES[name]
    count = max(1, round(case[-1] * scale))
    async with browser.page(case):
        for _ in range(2):
            await browser.batch(max(1, count // 5))
        return {"iterations": count, **await browser.batch(count)}


def memory_kib(pid):
    counters = {"Pss", "Private_Dirty", "Pss_Anon", "Rss", "SwapPss"}
    return {
        key: int(value.split()[0])
        for line in Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines()
        for key, _, value in [line.partition(":")]
        if key in counters
    }


async def snapshot(browser):
    heap = await browser.command("Runtime.getHeapUsage")
    return {"heap_bytes": heap, "kib": memory_kib(browser.pid)}


async def collect(browser):
    # Diagnostic only. Never used to warm or time normal page workloads.
    start = browser.clock()
    await browser.command("HeapProfiler.collectGarbage")
    return {**browser.elapsed(start), **await snapshot(browser)}


HOLD = {
    "held-single": ("move", 1, "hold", 1, 5000),
    "held-pair": ("move", 2, "hold", 1, 5000),
    "held-wide": ("move", 64, "hold", 1, 500),
    "held-query": ("query", 8192, "hold", 0, 512),
}


async def retention(browser, name, scale, natural):
    case = HOLD[name]
    count = max(1, round(case[-1] * scale))
    held = count if case[0] == "query" else 4 * count
    async with browser.page(case):
        await browser.batch(1)
        await browser.evaluate("release()")
        before = await snapshot(browser) if natural else await collect(browser)
        build = await browser.batch(count)
        allocated = await snapshot(browser)
        probes = await browser.evaluate("watch()")
        live = await snapshot(browser) if natural else await collect(browser)
        if await browser.evaluate("verify()") != held:
            raise RuntimeError(f"lost a snapshot in {name}")
        await browser.evaluate("release()")
        counts = {"probes": probes}
        if natural:
            await asyncio.sleep(0.10)
            counts["idle"] = await browser.evaluate("survivors()")
            # 8,388,608 JS array slots, with just one array exposed at a time.
            await browser.evaluate("""(() => {
                for (let i = 0; i < 128; i++) globalThis.pressure = new Array(65536).fill(i);
                globalThis.pressure = null;
            })()""")
            counts["pressure"] = await browser.evaluate("survivors()")
        dropped = await collect(browser)
        settled = await collect(browser)
        counts["forced"] = await browser.evaluate("survivors()")
    await asyncio.sleep(0.05)
    return dict(
        held=held,
        counts=counts,
        before=before,
        build=build,
        allocated=allocated,
        live=live,
        dropped=dropped,
        settled=settled,
        closed_kib=memory_kib(browser.pid),
    )


async def soak(browser, name, scale, batches, passive):
    async def sample():
        if passive:
            return {"kib": memory_kib(browser.pid)}
        return await snapshot(browser)

    recovery = {}
    case = CASES[name]
    count = max(1, round(case[-1] * scale))
    async with browser.page(case):
        for _ in range(5):
            await browser.batch(count)
        before = await sample()
        runs, samples = [], []
        for i in range(batches):
            runs.append(await browser.batch(count))
            if (i + 1) % 10 == 0 or i + 1 == batches:
                samples.append({"batch": i + 1, **await sample()})
        if len({r["value"] for r in runs}) != 1:
            raise RuntimeError("unstable result")
        if passive:
            # Only after all timed batches, query the inspector and force GC.
            await asyncio.sleep(1)
            recovery["idle"] = await snapshot(browser)
            recovery["gc"] = await collect(browser)
            recovery["settled"] = await collect(browser)
    await asyncio.sleep(0.05)
    return dict(
        iterations=count,
        before=before,
        runs=runs,
        samples=samples,
        recovery=recovery,
        closed_kib=memory_kib(browser.pid),
    )


async def churn(browser, name, scale, pages):
    case = HOLD[name]
    count = max(1, round(case[-1] * scale))
    samples = []
    for _ in range(pages):
        start = browser.clock()
        async with browser.page(case):
            result = await browser.batch(count)
            if await browser.evaluate("verify()") != (count if case[0] == "query" else 4 * count):
                raise RuntimeError("lost a snapshot before close")
        closed = browser.elapsed(start)
        samples.append({**closed, "build": result, "closed_kib": memory_kib(browser.pid)})
    await asyncio.sleep(0.25)
    return dict(iterations=count, samples=samples, idle_kib=memory_kib(browser.pid))


def sha256(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def fetch(binary, name, cpus, mode):
    # End-to-end CLI case including startup, parse, layout, script and teardown.
    # The same local catalogue is used for a one-shot scrape and a refresh.
    html = (
        "<!doctype html><style>li{height:20px}</style><ul>"
        + "".join(f"<li>Item {i}</li>" for i in range(1200))
        + "</ul>"
    )
    url = "data:text/html;base64," + base64.b64encode(html.encode()).decode()
    refresh = {"fetch-read": 0, "fetch-update": 1}[name]
    script = """
        (async () => {
            const list = document.querySelector('ul');
            const items = list.querySelectorAll('li');
            if (items.length !== 1200 || list.offsetHeight !== 24000) throw Error("catalogue");
            let sum = 0;
            for (const item of items) sum += Number(item.textContent.slice(5));
            if (REFRESH) {
                let changes = 0;
                const observer = new MutationObserver(records => {
                    for (const record of records)
                        changes += record.removedNodes.length + record.addedNodes.length;
                });
                observer.observe(list, {childList: true});
                list.innerHTML = '<li>New item</li>'.repeat(32);
                await Promise.resolve();
                if (changes !== 1232 || items[1199].textContent !== "Item 1199") throw Error("refresh");
                sum += changes;
            }
            return sum;
        })()
    """.replace("REFRESH", str(refresh))
    original = os.sched_getaffinity(0)
    try:
        os.sched_setaffinity(0, cpus)
        before = resource.getrusage(resource.RUSAGE_CHILDREN)
        tick = time.perf_counter_ns()
        proc = subprocess.run(
            [binary, "fetch", "--" + mode, "--eval-file", "-", url],
            input=script,
            text=True,
            capture_output=True,
            timeout=60,
        )
        wall_ms = (time.perf_counter_ns() - tick) / 1e6
        after = resource.getrusage(resource.RUSAGE_CHILDREN)
    finally:
        os.sched_setaffinity(0, original)
    if proc.returncode or proc.stdout.strip() != str(719400 + 1232 * refresh):
        raise RuntimeError((proc.returncode, proc.stdout[:300], proc.stderr[:500]))
    cpu_ms = 1000 * (after.ru_utime + after.ru_stime - before.ru_utime - before.ru_stime)
    return dict(wall_ms=wall_ms, cpu_ms=cpu_ms, value=proc.stdout.strip())


def orders(names, rounds, rng):
    # Balance positions over each block of N rounds and reverse adjacent
    # pairings on alternate blocks. Use identical case order within a round.
    block = 0
    while rounds:
        if block % 2 == 0:
            order = list(names)
            rng.shuffle(order)
        else:
            order.reverse()
        shifts = list(range(len(order)))
        rng.shuffle(shifts)
        for shift in shifts[:rounds]:
            yield order[shift:] + order[:shift]
            rounds -= 1
        block += 1


async def main(args):
    binaries = {}
    for arg in args.binary:
        name, path = arg.split("=", 1)
        if name in binaries:
            raise ValueError("use distinct labels, even for A/A runs")
        binaries[name] = Path(path).resolve(strict=True)
    suites = {
        "time": list(CASES),
        "fetch": ["fetch-read", "fetch-update"],
        "memory": list(HOLD),
        "natural": ["held-pair", "held-query"],
        "soak": ["pair-index"],
        "churn": ["held-pair"],
    }
    cases = args.cases or suites[args.suite]
    available = {"fetch": suites["fetch"], "time": CASES, "soak": CASES}.get(args.suite, HOLD)
    if len(set(cases)) != len(cases) or set(cases) - set(available):
        raise ValueError(f"select distinct cases from {list(available)}")
    if args.passive and args.suite != "soak":
        raise ValueError("--passive is only supported by soak")
    if args.suite == "fetch" and args.scale is not None:
        raise ValueError("the fetch fixture has a fixed size")
    cpus = {int(cpu) for cpu in args.cpus.split(",")}
    scale = args.scale if args.scale is not None else {"soak": 0.25, "churn": 0.2}.get(args.suite, 1)
    if min(args.rounds, args.pages, args.batches, scale) <= 0:
        raise ValueError("counts and scale must be positive")
    metadata = {
        "args": vars(args),
        "platform": platform.platform(),
        "python": sys.version,
        "sha256": {label: sha256(path) for label, path in binaries.items()},
        "fixture_sha256": hashlib.sha256(FIXTURE.encode()).hexdigest(),
        "script_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
        "cases": {name: available[name] if args.suite != "fetch" else None for name in cases},
        "scale": scale,
    }
    rng = random.Random(args.seed)
    checks = {}
    with Path(args.output).open("x") as out:
        print(json.dumps(metadata), file=out, flush=True)
        for index, labels in enumerate(orders(binaries, args.rounds, rng)):
            permutation = rng.sample(cases, len(cases))
            for label in labels:
                print(f"{index + 1}/{args.rounds} {label}", flush=True)
                if args.suite == "fetch":
                    for name in permutation:
                        result = fetch(binaries[label], name, cpus, args.mode)
                        row = dict(round=index, binary=label, case=name, result=result)
                        print(json.dumps(row), file=out, flush=True)
                    continue
                # Memory scenarios need a fresh allocator for every variant
                # and case. For timings, isolate cases in fresh page targets.
                groups = [permutation] if args.suite == "time" else [[name] for name in permutation]
                for group in groups:
                    async with server(binaries[label], cpus, "--" + args.mode) as browser:
                        for name in group:
                            if args.suite == "time":
                                result = await timing(browser, name, scale)
                                if checks.setdefault(name, result["value"]) != result["value"]:
                                    raise RuntimeError(f"{name}: result differs between runs")
                            elif args.suite in ("memory", "natural"):
                                result = await retention(browser, name, scale, args.suite == "natural")
                            elif args.suite == "soak":
                                result = await soak(browser, name, scale, args.batches, args.passive)
                            else:
                                result = await churn(browser, name, scale, args.pages)
                            row = dict(round=index, binary=label, case=name, result=result)
                            print(json.dumps(row), file=out, flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", action="append", required=True, metavar="LABEL=PATH")
    parser.add_argument("--output", required=True, help="new JSONL file")
    parser.add_argument("--cpus", required=True, help="comma-separated Linux CPUs for moli")
    parser.add_argument("--rounds", type=int, default=1)
    parser.add_argument("--mode", choices=["realtime", "lazy"], default="realtime")
    parser.add_argument(
        "--suite", choices=["time", "memory", "natural", "soak", "churn", "fetch"], default="time"
    )
    parser.add_argument("--cases", nargs="+")
    parser.add_argument("--scale", type=float)
    parser.add_argument("--seed", type=int, default=6929)
    parser.add_argument("--batches", type=int, default=300)
    parser.add_argument(
        "--passive",
        action="store_true",
        help="soak with process-only sampling until the post-run diagnostics",
    )
    parser.add_argument("--pages", type=int, default=25)
    asyncio.run(main(parser.parse_args()))
