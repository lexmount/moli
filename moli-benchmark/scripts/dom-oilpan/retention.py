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

from moli_benchmark.dom_gc import NATIVE_FIELDS, native_stats
from run import page, resolve_engines, source

CASES = (
    "plain",
    "img",
    "loaded",
    "svg",
    "custom",
    "shadow",
    "template",
    "describe",
    "snapshot",
    "mixed",
)


def workload():
    # Instrument only this probe. Capture the container at the creation site
    # and keep the checks, markup and reads identical to fieldBatch.
    field = source("field")
    creation = "const root = box(markup[i]);"
    if field.count(creation) != 1:
        raise ValueError("Field container creation site changed")
    replay = field.replace(creation, creation + " capture(root);")
    return f"{source('retention')}; const probe=({replay}).fieldBatch; probe.count"


async def inspect_batch(command, evaluate, case, jobs):
    if case in ("loaded", "mixed"):
        await evaluate(
            "Promise.all(loads).then(() => loads.length = 0)", await_promise=True
        )
    if case in ("snapshot", "mixed"):
        snapshot = await command("DOMSnapshot.captureSnapshot", {"computedStyles": []})
        if len(snapshot["documents"][0]["nodes"]["backendNodeId"]) < jobs * 400:
            raise ValueError("snapshot missed the Field rows")
    elif case == "describe":
        try:
            for i in range(jobs):
                obj = await command(
                    "Runtime.evaluate",
                    {"expression": f"batch[{i}]", "objectGroup": "roots"},
                )
                result = await command(
                    "DOM.describeNode",
                    {"objectId": obj["result"]["objectId"], "depth": 0},
                )
                if not result["node"]["backendNodeId"]:
                    raise ValueError("missing backend node ID")
        finally:
            await command("Runtime.releaseObjectGroup", {"objectGroup": "roots"})
    if case in ("snapshot", "describe", "loaded", "mixed"):
        await evaluate("for (const root of batch.splice(0)) root.remove()")


async def sample(engine, js, batches, hold, case, logs=None):
    async with page(*engine, logs=logs, images=case in ("loaded", "mixed")) as (
        command,
        evaluate,
    ):
        init = "[]" if hold else "null"
        jobs = await evaluate(f"const kept={init}, kind={json.dumps(case)}; {js}")
        for _ in range(batches):
            if await evaluate("probe.run()") != jobs * 400:
                raise ValueError("bad Field replay")
            await inspect_batch(command, evaluate, case, jobs)
        expected = jobs * batches if hold else 0
        if await evaluate("refs.length") != jobs * batches:
            raise ValueError("missing reachability samples")
        if await evaluate("kept?.length ?? 0") != expected:
            raise ValueError("unexpected root count")

        async def collect():
            start = time.perf_counter_ns()
            await command("HeapProfiler.collectGarbage")
            return (time.perf_counter_ns() - start) / 1e6

        first = await collect()
        intact = await evaluate(
            f"(kept?.length ?? 0) === {expected} && "
            "(!kept || kept.every((root, i) => refs[i].deref() === root && intact(root)))"
        )
        if not intact:
            raise ValueError("roots or rows lost across GC")
        await evaluate("if (kept) kept.length=0; void 0")
        # Collection and retirement can span several inspector dispatches.
        # Keep each request separate so that delayed work is visible.
        tail = {f"gc{i}_ms": await collect() for i in range(2, 6)}
        return dict(
            roots_created=jobs * batches,
            wrappers_remaining=await evaluate("refs.filter(ref => ref.deref()).length"),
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
    parser.add_argument("--case", choices=CASES, default="plain")
    parser.add_argument("--require-collected", action="store_true")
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
    config = {
        "sha256": hashes,
        "case": args.case,
        "workload": hashlib.sha256(js.encode()).hexdigest(),
        "batches": args.batches,
        "trials": args.trials,
        "native_stats": args.native_stats,
    }
    (args.out / "config.json").write_text(json.dumps(config, indent=2))
    samples = {}
    stages = []
    maintenance = []
    with (args.out / "raw.jsonl").open("w") as log:
        for trial in range(args.trials):
            for i, batches in enumerate(args.batches):
                for hold in (False, True):
                    names = list(engines)
                    shift = (trial + i + hold) % len(names)
                    for label in names[shift:] + names[:shift]:
                        engine = engines[label]
                        logs = [] if args.native_stats and not engine[1] else None
                        values = await sample(
                            engine, js, batches, hold, args.case, logs
                        )
                        mode = "hold" if hold else "drop"
                        key = (label, batches, mode)
                        if logs is not None:
                            requests, scheduled = native_stats(logs)
                            run = {
                                "engine": label,
                                "batches": batches,
                                "mode": mode,
                                "trial": trial + 1,
                            }
                            for row in requests:
                                wall_ms = values[f"gc{row['request']}_ms"]
                                stages.append(dict(**run, wall_ms=wall_ms, **row))
                            maintenance.extend(dict(**run, **row) for row in scheduled)
                        samples.setdefault(key, []).append(values)
                        print(
                            json.dumps(
                                dict(
                                    engine=label,
                                    case=args.case,
                                    mode=mode,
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
        # Mixed runs can begin with an older binary that omits INDEX.
        # Keep those fields blank, distinct from an observed zero.
        for name, rows, positions in (
            ("native", stages, ["wall_ms", "request"]),
            ("maintenance", maintenance, ["after_request"]),
        ):
            columns = [
                "engine",
                "batches",
                "mode",
                "trial",
                *positions,
                *NATIVE_FIELDS["GC"],
                *NATIVE_FIELDS["ALLOC"],
                *NATIVE_FIELDS["INDEX"][1:],
            ]
            with (args.out / f"{name}.csv").open("w", newline="") as dst:
                writer = csv.DictWriter(dst, fieldnames=columns)
                writer.writeheader()
                writer.writerows(rows)
    with (args.out / "retention.csv").open("w", newline="") as dst:
        writer = csv.writer(dst)
        columns = list(next(iter(samples.values()))[0])
        writer.writerow(["engine", "batches", "mode", *columns])
        for key, values in sorted(samples.items()):
            writer.writerow(
                [*key, *[round(median(v[c] for v in values), 5) for c in columns]]
            )
    if args.require_collected:
        for key, values in samples.items():
            remaining = max(v["wrappers_remaining"] for v in values)
            if remaining:
                raise ValueError(
                    f"{args.case} {key} retained {remaining} root wrappers"
                )


if __name__ == "__main__":
    asyncio.run(main())
