"""Run each Field batch in its own Runtime.evaluate on a fresh page per trial.

    uv run python scripts/dom-oilpan/turns.py --moli ref ../target/release/moli \
        --chromium /path/to/chromium --trials 3 --batches 80 --out results/turns

The empty control runs first to keep the measured Field turns consecutive.
JS time covers fieldBatch.run(). The CDP round trip includes the JS work,
turn exit and client overhead. Their difference cannot isolate publication
cost. Throughput excludes controls, warmups and both post-run GC requests.
turns.csv reports medians of the per-process metrics in trials.csv.
"""

import argparse
import asyncio
import csv
import hashlib
import json
import math
import os
import time
from pathlib import Path
from statistics import median

from run import page, resolve_engines, source


async def sample(engine, args, field):
    async with page(*engine) as (command, evaluate):
        product = (await command("Browser.getVersion"))["product"]
        # Use the same request length and return shape for the control.
        jobs = await evaluate(f"""
            const bench = ({field}).fieldBatch;
            globalThis.turn = active => {{
                const start = performance.now();
                const checksum = active ? bench.run() : bench.count * 400;
                return [performance.now() - start, checksum];
            }};
            bench.count
        """)

        async def turn(expr):
            start = time.perf_counter_ns()
            result = await evaluate(expr)
            wall_ms = (time.perf_counter_ns() - start) / 1e6
            js_ms, checksum = result
            if checksum != jobs * 400 or not math.isfinite(js_ms) or js_ms < 0:
                raise ValueError(f"invalid {expr} result {result}")
            return dict(js_ms=js_ms, wall_ms=wall_ms, checksum=checksum)

        for _ in range(args.warmups):
            await turn("turn(0)")
        empty = [await turn("turn(0)") for _ in range(args.batches)]
        for _ in range(args.warmups):
            await turn("turn(1)")
        start = time.perf_counter_ns()
        batches = [await turn("turn(1)") for _ in range(args.batches)]
        elapsed_ms = (time.perf_counter_ns() - start) / 1e6
        gc_ms = []
        for _ in range(2):
            start = time.perf_counter_ns()
            await command("HeapProfiler.collectGarbage")
            gc_ms.append((time.perf_counter_ns() - start) / 1e6)
        return dict(
            product=product,
            jobs_per_batch=jobs,
            empty=empty,
            batches=batches,
            elapsed_ms=elapsed_ms,
            gc_ms=gc_ms,
        )


def metrics(row):
    batches = row["batches"]
    wall = sorted(t["wall_ms"] for t in batches)
    js = sorted(t["js_ms"] for t in batches)
    p95 = math.ceil(0.95 * len(batches)) - 1
    return dict(
        jobs_per_second=1000 * row["jobs_per_batch"] * len(batches) / row["elapsed_ms"],
        js_median_ms=median(js),
        js_p95_ms=js[p95],
        wall_median_ms=median(wall),
        wall_p95_ms=wall[p95],
        outside_js_median_ms=median(t["wall_ms"] - t["js_ms"] for t in batches),
        empty_wall_median_ms=median(t["wall_ms"] for t in row["empty"]),
        gc1_ms=row["gc_ms"][0],
        gc2_ms=row["gc_ms"][1],
        gc_total_ms=sum(row["gc_ms"]),
    )


def write_csv(path, rows):
    with path.open("w", newline="") as stream:
        writer = csv.DictWriter(stream, fieldnames=rows[0])
        writer.writeheader()
        for row in rows:
            writer.writerow(
                {k: round(v, 5) if isinstance(v, float) else v for k, v in row.items()}
            )


async def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument(
        "--moli", nargs=2, action="append", default=[], metavar=("NAME", "BINARY")
    )
    parser.add_argument("--chromium", type=Path)
    parser.add_argument("--trials", type=int, default=3)
    parser.add_argument("--batches", type=int, default=80)
    parser.add_argument("--warmups", type=int, default=2)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    if min(args.trials, args.batches) < 1 or args.warmups < 0:
        parser.error("trials and batches must be positive and warmups nonnegative")
    engines, hashes = resolve_engines(args, parser)
    field = source("field")
    args.out.mkdir(parents=True, exist_ok=True)
    metadata = dict(
        sha256=hashes,
        field_sha256=hashlib.sha256(field.encode()).hexdigest(),
        trials=args.trials,
        batches=args.batches,
        warmups=args.warmups,
        cpus=sorted(os.sched_getaffinity(0))
        if hasattr(os, "sched_getaffinity")
        else None,
    )
    (args.out / "config.json").write_text(json.dumps(metadata, indent=2))
    trials = []
    order = list(engines)
    with (args.out / "raw.jsonl").open("w") as stream:
        for trial in range(1, args.trials + 1):
            for name in order:
                row = await sample(engines[name], args, field)
                print(
                    json.dumps(dict(engine=name, trial=trial, **row)),
                    file=stream,
                    flush=True,
                )
                stats = metrics(row)
                trials.append(dict(engine=name, trial=trial, **stats))
                print(
                    trial,
                    name,
                    round(stats["jobs_per_second"], 2),
                    "jobs/s",
                    flush=True,
                )
            order = order[1:] + order[:1]
    write_csv(args.out / "trials.csv", trials)
    summary = []
    for name in engines:
        records = [r for r in trials if r["engine"] == name]
        summary.append(
            dict(engine=name, **{k: median(r[k] for r in records) for k in stats})
        )
    write_csv(args.out / "turns.csv", summary)


if __name__ == "__main__":
    asyncio.run(main())
