"""Time explicit collection after dropping, retaining and releasing Field roots.

Each mode uses a fresh process. A forced collection includes CDP overhead and
native maintenance. It cannot be interpreted as a natural GC pause.
"""

import argparse
import asyncio
import csv
import hashlib
import json
import os
import time
from pathlib import Path
from statistics import median

from run import page, resolve_engines, source


def workload():
    # Instrument only this probe. Capture the container at the creation site
    # and keep the checks, markup and reads identical to fieldBatch.
    field = source("field")
    creation = "const root = box(markup[i]);"
    if field.count(creation) != 1:
        raise ValueError("Field container creation site changed")
    return field.replace(creation, creation + " if (kept) kept.push(root);")


def native_stats(logs):
    """Match one pair of renderer records to each explicit collection."""

    def records(marker, fields):
        rows = []
        for line in logs:
            _, found, payload = line.partition(marker)
            if found:
                numbers = map(int, payload.strip().split(","))
                rows.append(dict(zip(fields.split(), numbers, strict=True)))
        if len(rows) != 5:
            raise ValueError(f"expected five {marker} records, received {len(rows)}")
        return rows

    gc = records(
        "DOM_GC,", "dom_len live bound dead retired pre_us dispatch_us post_us"
    )
    alloc = records("DOM_ALLOC,", "immediate allocated writes blocks")
    for request, (stage, counts) in enumerate(zip(gc, alloc, strict=True), 1):
        if stage["live"] + stage["retired"] != counts["allocated"]:
            raise ValueError("inconsistent Oilpan node counters")
        yield dict(request=request, **stage, **counts)


async def sample(engine, js, batches, hold, logs=None):
    async with page(*engine, logs=logs) as (command, evaluate):
        init = "[]" if hold else "null"
        jobs = await evaluate(
            f"const kept={init}, probe=({js}).fieldBatch; probe.count"
        )
        for _ in range(batches):
            if await evaluate("probe.run()") != jobs * 400:
                raise ValueError("bad Field replay")
        expected = jobs * batches if hold else 0
        if await evaluate("kept?.length ?? 0") != expected:
            raise ValueError("unexpected root count")

        async def collect():
            start = time.perf_counter_ns()
            await command("HeapProfiler.collectGarbage")
            return (time.perf_counter_ns() - start) / 1e6

        first = await collect()
        intact = await evaluate(
            f"(kept?.length ?? 0) === {expected} && "
            "(!kept || kept.every(root => root.childElementCount === 401))"
        )
        if not intact:
            raise ValueError("roots or rows lost across GC")
        await evaluate("if (kept) kept.length=0; void 0")
        # Collection and retirement can span several inspector dispatches.
        # Keep each request separate so that delayed work is visible.
        tail = {f"gc{i}_ms": await collect() for i in range(2, 6)}
        return dict(
            roots_created=jobs * batches,
            held_before_first=expected,
            gc1_ms=first,
            **tail,
        )


async def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--moli", nargs=2, action="append", default=[], metavar=("NAME", "BINARY")
    )
    parser.add_argument("--chromium", type=Path)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--batches", type=int, nargs="+", default=[8, 32, 80])
    parser.add_argument("--trials", type=int, default=3)
    parser.add_argument(
        "--native-stats",
        action="store_true",
        help="record Moli Oilpan maintenance counters for each GC request",
    )
    args = parser.parse_args()
    if min(args.trials, *args.batches) < 1 or len(set(args.batches)) != len(
        args.batches
    ):
        parser.error("supply a positive trial count and distinct positive batch counts")
    engines, hashes = resolve_engines(args, parser)
    if args.native_stats:
        if not args.moli:
            parser.error("--native-stats requires a Moli binary with Oilpan counters")
        os.environ["MOLI_DOM_GC_STATS"] = "1"
    js = workload()
    args.out.mkdir(parents=True, exist_ok=True)
    config = dict(
        sha256=hashes,
        workload=hashlib.sha256(js.encode()).hexdigest(),
        batches=args.batches,
        trials=args.trials,
        native_stats=args.native_stats,
    )
    (args.out / "config.json").write_text(json.dumps(config, indent=2))
    samples = {}
    stages = []
    with (args.out / "raw.jsonl").open("w") as log:
        for trial in range(args.trials):
            for i, batches in enumerate(args.batches):
                for hold in (False, True):
                    names = list(engines)
                    shift = (trial + i + hold) % len(names)
                    for label in names[shift:] + names[:shift]:
                        engine = engines[label]
                        logs = [] if args.native_stats and not engine[1] else None
                        values = await sample(engine, js, batches, hold, logs)
                        mode = "hold" if hold else "drop"
                        key = (label, batches, mode)
                        if logs is not None:
                            for row in native_stats(logs):
                                stages.append(
                                    dict(
                                        engine=label,
                                        batches=batches,
                                        mode=mode,
                                        trial=trial + 1,
                                        wall_ms=values[f"gc{row['request']}_ms"],
                                        **row,
                                    )
                                )
                        samples.setdefault(key, []).append(values)
                        print(
                            json.dumps(
                                dict(
                                    engine=label,
                                    batches=batches,
                                    trial=trial + 1,
                                    **values,
                                )
                            ),
                            file=log,
                            flush=True,
                        )
                        print(trial + 1, *key, round(values["gc1_ms"], 2), flush=True)
    if stages:
        with (args.out / "native.csv").open("w", newline="") as dst:
            writer = csv.DictWriter(dst, fieldnames=list(stages[0]))
            writer.writeheader()
            writer.writerows(stages)
    with (args.out / "retention.csv").open("w", newline="") as dst:
        writer = csv.writer(dst)
        columns = list(next(iter(samples.values()))[0])
        writer.writerow(["engine", "batches", "mode", *columns])
        for key, values in sorted(samples.items()):
            writer.writerow(
                [*key, *[round(median(v[c] for v in values), 5) for c in columns]]
            )


if __name__ == "__main__":
    asyncio.run(main())
