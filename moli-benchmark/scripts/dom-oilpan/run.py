"""Compare DOM components on the same CDP workload in new, isolated processes.

From moli-benchmark, for example

    uv run python scripts/dom-oilpan/run.py --moli candidate ../target/release/moli \
        --chromium /path/to/chromium --trials 3 --out results/components

Use --cases fieldBatch fieldSplit to run just the Field composition. Use a
separate --profile run to collect V8 CPU profiles without timing those runs.
"""

import argparse
import asyncio
import csv
import hashlib
import json
import math
import os
import re
import statistics
from contextlib import asynccontextmanager
from pathlib import Path

from moli_benchmark.raw_cdp import connect_raw_cdp
from moli_benchmark.target_serve import start_target_serve, stop_target_serve

HERE = Path(__file__).resolve().parent
GROUPS = (
    "field",
    "field_access",
    "field_clear",
    "field_fanout",
    "parser",
    "query",
    "access",
    "shape",
    "index",
    "wrappers",
    "strings",
    "events",
    "transfer",
    "paths",
    "bindings",
    "text_metrics",
    "signatures",
    "structure",
    "list_access",
    "documents",
    "views_hot",
    "views_cursor",
)


@asynccontextmanager
async def page(binary, chrome, *, logs=None, images=False):
    flags = () if chrome else ("--lazy", "--timeout", "60")
    if images and not chrome:
        flags += ("--image",)
    handle = start_target_serve(
        "chrome-cdp" if chrome else "moli", binary, 30, extra_args=flags
    )
    try:
        client = await connect_raw_cdp(handle.endpoint)
        try:
            session = None

            async def command(method, params=None):
                sid = None if method.startswith(("Target.", "Browser.")) else session
                request = await client.send(method, params, session_id=sid)
                response, events = await client.recv_until_id(
                    request, timeout=60, method=method
                )
                for event in events:
                    if event.get("method") == "Runtime.exceptionThrown":
                        raise RuntimeError(event)
                return response["result"]

            async def evaluate(expr, *, await_promise=False):
                params = {"expression": expr, "returnByValue": True}
                if await_promise:
                    params["awaitPromise"] = True
                reply = await command("Runtime.evaluate", params)
                if "exceptionDetails" in reply:
                    raise RuntimeError(reply["exceptionDetails"])
                return reply["result"].get("value")

            target = await command("Target.createTarget", {"url": "about:blank"})
            info = await command("Target.attachToTarget", {**target, "flatten": True})
            session = info["sessionId"]
            await command("Runtime.enable")
            await evaluate(
                "if (!document.body) document.documentElement.appendChild(document.createElement('body'))"
            )
            yield command, evaluate
            await command("Target.closeTarget", target)
        finally:
            await client.websocket.close()
    finally:
        stop_target_serve(handle)
        if logs is not None:
            logs.extend(handle.logs)


def source(group):
    return (HERE / f"{group}.js").read_text().strip().removesuffix(";")


async def discover(engine, groups):
    cases = {}
    one_shot = set()
    workers = set()
    for group in groups:
        async with page(*engine) as (_, evaluate):
            entries = await evaluate(
                f"Object.entries({source(group)}).map(([k, t]) => [k, !!t.once, !!t.worker])"
            )
            for name, once, worker in entries:
                if name in cases or not re.fullmatch("[A-Za-z][A-Za-z0-9_]*", name):
                    raise ValueError(f"invalid or duplicate case {name}")
                cases[name] = group
                if once:
                    one_shot.add(name)
                if worker:
                    workers.add(name)
    return cases, one_shot, workers


async def unsupported_webgl_cases(chromium, cases):
    probes = [name for name in cases if name.startswith("webgl")]
    if not probes:
        return set()
    async with page(chromium, True) as (_, evaluate):
        available = await evaluate(
            "['webgl', 'webgl2'].filter(kind => new OffscreenCanvas(4, 4).getContext(kind))"
        )
    return {
        name
        for name in probes
        if ("webgl2" if name.startswith("webgl2") else "webgl") not in available
    }


async def sample(engine, group, name, args, label, trial, worker):
    async with page(*engine) as (command, evaluate):
        version = (await command("Browser.getVersion"))["product"]
        case = f"({source(group)})[{json.dumps(name)}]"
        if args.profile:
            await evaluate(f"globalThis.bench = {case}; void 0")
            await evaluate("bench.setup?.(); bench.run()")
            await command("Profiler.enable")
            await command("Profiler.setSamplingInterval", {"interval": 250})
            await command("Profiler.start")
            await evaluate(f"""(() => {{
                for (let i = 0; i < {args.profile}; i++) {{
                    bench.setup?.();
                    bench.run();
                }}
            }})()""")
            profile = (await command("Profiler.stop"))["profile"]
            if not profile["nodes"] or not profile.get("samples"):
                raise ValueError("empty CPU profile")
            path = args.out / f"{label}-{name}-{trial}.cpuprofile"
            path.write_text(json.dumps(profile))
            return None
        measure = f"{source('measure')}({case}, {args.warmups}, {args.samples}, {args.minimum_ms})"
        if worker:
            measure = f"{source('worker')}({json.dumps(measure)})"
        observed = await evaluate(measure, await_promise=worker)
        durations = [t["ms"] for t in observed["times"]]
        phases = [t for entry in observed["times"] for t in entry["phases"].values()]
        if (
            not all(math.isfinite(t) and t >= 0 for t in durations + phases)
            or not observed["count"]
        ):
            raise ValueError(observed)
        return dict(
            engine=label,
            version=version,
            trial=trial,
            group=group,
            case=name,
            median_ms=statistics.median(durations),
            **observed,
        )


def summarize(rows, destination):
    result = []
    for name in dict.fromkeys(r["case"] for r in rows):
        checked = [r for r in rows if r["case"] == name]
        if len({(r["count"], r["unit"], r["checksum"]) for r in checked}) != 1:
            raise ValueError(f"inconsistent results in {name}")
        first = checked[0]
        for engine in dict.fromkeys(r["engine"] for r in checked):
            records = [r for r in checked if r["engine"] == engine]

            def add(stage, medians, first=first, name=name, engine=engine):
                duration = statistics.median(medians)
                result.append(
                    {
                        "group": first["group"],
                        "case": name,
                        "stage": stage,
                        "engine": engine,
                        "count": first["count"],
                        "unit": first["unit"],
                        "ms": round(duration, 5),
                        "ns_per_op": round(duration * 1e6 / first["count"], 3),
                        "minimum_ms": round(min(medians), 5),
                        "maximum_ms": round(max(medians), 5),
                    }
                )

            add("total", [r["median_ms"] for r in records])
            for stage in first["times"][0]["phases"]:
                add(
                    stage,
                    [
                        statistics.median(t["phases"][stage] for t in r["times"])
                        for r in records
                    ],
                )
    with destination.open("w", newline="") as fd:
        writer = csv.DictWriter(fd, fieldnames=result[0])
        writer.writeheader()
        writer.writerows(result)


def resolve_engines(args, parser):
    engines = {name: (Path(binary).resolve(), False) for name, binary in args.moli}
    if args.chromium:
        engines["chromium"] = (args.chromium.resolve(), True)
    if not engines or len(engines) != len(args.moli) + bool(args.chromium):
        parser.error("provide at least one engine, with unique names")
    hashes = {}
    for label, (binary, _) in engines.items():
        if (
            not re.fullmatch(r"[a-zA-Z0-9_.-]+", label)
            or not binary.is_file()
            or not os.access(binary, os.X_OK)
        ):
            parser.error(f"invalid engine {label} at {binary}")
        with binary.open("rb") as stream:
            hashes[label] = hashlib.file_digest(stream, "sha256").hexdigest()
    return engines, hashes


async def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--moli", nargs=2, action="append", default=[], metavar=("NAME", "BINARY")
    )
    parser.add_argument("--chromium", type=Path)
    parser.add_argument(
        "--groups",
        nargs="+",
        choices=GROUPS,
        default=GROUPS,
    )
    parser.add_argument("--cases", nargs="+")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--trials", type=int, default=3)
    parser.add_argument("--warmups", type=int, default=2)
    parser.add_argument("--samples", type=int, default=7)
    parser.add_argument("--minimum-ms", type=float, default=2.0)
    parser.add_argument("--profile", type=int, metavar="ITERATIONS", default=0)
    args = parser.parse_args()
    if (
        min(args.trials, args.warmups, args.samples) < 1
        or not math.isfinite(args.minimum_ms)
        or args.minimum_ms < 0
        or args.profile < 0
    ):
        parser.error("invalid sampling parameters")
    engines, hashes = resolve_engines(args, parser)
    catalog, one_shot, workers = await discover(next(iter(engines.values())), args.groups)
    cases = args.cases or list(catalog)
    if len(cases) != len(set(cases)):
        parser.error("each case can appear only once")
    if unknown := set(cases).difference(catalog):
        parser.error(f"unknown cases {sorted(unknown)}")
    if args.chromium and (
        unsupported := await unsupported_webgl_cases(args.chromium, cases)
    ):
        if args.cases:
            parser.error(f"unsupported WebGL cases for Chromium {sorted(unsupported)}")
        print("Skipping WebGL cases unsupported by Chromium", sorted(unsupported))
        cases = [name for name in cases if name not in unsupported]
    if args.profile:
        unsupported = one_shot | workers
        if args.cases and unsupported.intersection(cases):
            parser.error("the page profiler requires a repeatable main-thread probe")
        cases = [name for name in cases if name not in unsupported]
        if not cases:
            parser.error("select a repeatable benchmark for profiling")
    args.out.mkdir(parents=True, exist_ok=True)
    sources = {
        group: hashlib.sha256(source(group).encode()).hexdigest()
        for group in sorted({*args.groups, "measure", "worker"})
    }
    metadata = {
        "sha256": hashes,
        "source_sha256": sources,
        "cases": cases,
        "trials": args.trials,
        "warmups": args.warmups,
        "samples": args.samples,
        "minimum_ms": args.minimum_ms,
        "profile": args.profile,
        "cpus": sorted(os.sched_getaffinity(0))
        if hasattr(os, "sched_getaffinity")
        else None,
    }
    (args.out / "config.json").write_text(json.dumps(metadata, indent=2))
    rows = []
    with (args.out / "raw.jsonl").open("w") as stream:
        for trial in range(args.trials):
            for i, name in enumerate(cases):
                order = list(engines)
                shift = (trial + i) % len(order)
                for label in order[shift:] + order[:shift]:
                    row = await sample(
                        engines[label], catalog[name], name, args, label, trial + 1, name in workers
                    )
                    if row:
                        rows.append(row)
                        print(json.dumps(row), file=stream, flush=True)
                        print(
                            trial + 1,
                            label,
                            name,
                            round(row["median_ms"], 4),
                            flush=True,
                        )
                    else:
                        print(trial + 1, label, name, "profiled", flush=True)
    if rows:
        summarize(rows, args.out / "components.csv")


if __name__ == "__main__":
    asyncio.run(main())
