r"""Compare DOM ownership in release Moli binaries on Linux.

Run from moli-benchmark using its Python environment.

    python scripts/probe-dom-oilpan.py ./old ./candidate --trials 3 --jsonl results.jsonl
    python scripts/probe-dom-oilpan.py ../target/release/moli --cases original worlds \
        --batches 2 --jobs 1 --rows 8 --require-collected

Each case uses a fresh process. Field defaults to 80 batches of four 400-row
trees. "eligible" reads section/span via lastElementChild. The li, output and
collection cases each change one thing. "original" changes all three, reading
output/li via children[1]. One WeakRef samples each tree. Batch timings include
the CDP round trip. End-to-end jobs/s also includes per-batch memory sampling.
Only the post phase requests GC. RSS, anonymous PSS and SwapPss are in KiB.

"worlds" keeps two realms active, each holding only a live children collection
for its own detached tree. A weak reference in the main realm also observes the
isolated realm's tree. Both realms run up to four batches of unrelated original
Field churn. We drop the main and isolated references in turn, collecting and
checking that every remaining owner, expando and collection survives.

JSONL contains one record per process. Probe pairs are [sampled, alive].
Retention is reported even for older binaries. --require-collected also fails
if unowned wrappers remain after GC. Losing a held owner always fails.
"""

import argparse
import asyncio
import hashlib
import importlib.util
import json
import math
import os
import sys
import time
from contextlib import nullcontext
from pathlib import Path

CASES = ("eligible", "li", "output", "collection", "original", "worlds")


def load_fixture():
    path = Path(__file__).with_name("probe-detached-subtrees.py")
    spec = importlib.util.spec_from_file_location("detached_subtrees", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


FIELD = """((kind, jobs, rows) => {
  if (!document.body) document.documentElement.appendChild(document.createElement('body'));
  const original = kind === 'original';
  const cell = original || kind === 'li' ? 'li' : 'span';
  const tag = original || kind === 'output' ? 'output' : 'section';
  const read = original || kind === 'collection'
    ? item => [item.firstElementChild.textContent, item.children[1].textContent]
    : item => [item.firstElementChild.textContent, item.lastElementChild.textContent];
  const expected = Array.from({length: rows}, (_, i) => ['SKU-' + i, String((i*31+17)%10007)]);
  const source = expected.map(([key, value]) =>
    '<' + cell + '><b>' + key + '</b><i>' + value + '</i></' + cell + '>').join('');
  const probes = [];
  let batch = 0;
  globalThis.countProbes = () => [probes.length, probes.filter(w => w.deref() !== undefined).length];
  globalThis.churn = () => {
    for (let i = 0; i < jobs; ++i) {
      const n = Math.floor(batch / 16) * 1000 + batch % 16 * jobs + i;
      const box = document.createElement('div');
      box.innerHTML = '<' + tag + '>' + n + '</' + tag + '>' + source;
      if (box.querySelector(tag).textContent !== String(n)) throw Error('wrong prefix');
      const list = box.querySelectorAll(cell);
      const values = Array.from(list, read);
      if (values.length !== rows || values.some(([key, v], j) =>
          key !== expected[j][0] || v !== expected[j][1])) throw Error('wrong row data');
      probes.push(new WeakRef(list[Math.min(123, rows - 1)]));
    }
    ++batch;
    return (3 + rows * 5) * jobs;
  };
})"""

OWNERS = """(isolated => {
  function tree() {
    const root = document.createElement('section');
    root.innerHTML = '<li data-id="42"><b>ok</b></li>';
    return root;
  }
  if (!isolated) {
    const shared = tree();
    shared.firstChild.marker = 7;
    document.body.append(shared);
    globalThis.peer = new WeakRef(shared);
  }
  const mark = isolated ? 13 : 11;
  let held;
  const weak = [];
  function capture(root) {
    const item = root.firstChild;
    if (item.marker !== undefined) throw Error('expando leaked across worlds');
    item.marker = mark;
    held = item.children;
    held.marker = mark;
    for (const value of [root, item, held, item.dataset]) weak.push(new WeakRef(value));
    if (isolated) root.remove();
  }
  capture(isolated ? document.body.lastElementChild : tree());
  globalThis.dropOwner = () => { held = null; };
  globalThis.checkOwner = () => {
    const [root, item, list, data] = weak.map(w => w.deref());
    if (held && !(root && item && data && held === list && list.marker === mark &&
        root.firstChild === item && item.parentElement === root && item.marker === mark &&
        item.children === held && held[0] === item.firstChild && root.textContent === 'ok' &&
        item.dataset === data && data.id === '42')) throw Error('lost owner or identity');
    return [weak.length, weak.filter(w => w.deref() !== undefined).length];
  };
})"""


async def evaluate(command, expression, context=None):
    params = {"expression": expression, "returnByValue": True, "awaitPromise": True}
    if context is not None:
        params["contextId"] = context
    reply = await command("Runtime.evaluate", params)
    if "exceptionDetails" in reply:
        raise RuntimeError(reply["exceptionDetails"])
    return reply["result"].get("value")


async def snapshot(command, pid):
    heap = await command("Runtime.getHeapUsage")
    fields = {"Rss", "Pss_Anon", "SwapPss"}
    values = {}
    for line in Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines():
        key, _, value = line.partition(":")
        if key in fields:
            values[key] = int(value.split()[0])
    if values.keys() != fields:
        raise RuntimeError(f"incomplete smaps_rollup for pid {pid}")
    return dict(**values, v8used=heap["usedSize"])


async def churn(command, args, context=None):
    count = await evaluate(command, "churn()", context)
    if count != (3 + args.rows * 5) * args.jobs:
        raise RuntimeError(f"unexpected batch size: {count}")
    return count


async def counts(command, expected, context=None):
    pair = await evaluate(command, "countProbes()", context)
    if pair[0] != expected or not 0 <= pair[1] <= expected:
        raise RuntimeError(f"expected {expected} probes, got {pair}")
    return pair


async def field(command, pid, case, args):
    def clock():
        # Linux process CPU clock, all threads of the target process.
        return time.perf_counter_ns(), time.clock_gettime_ns((~pid << 3) | 2)

    def elapsed(start):
        wall, cpu = clock()
        return dict(wall_ms=(wall - start[0]) / 1e6, cpu_ms=(cpu - start[1]) / 1e6)

    await evaluate(command, f"{FIELD}('{case}', {args.jobs}, {args.rows})")
    before = await snapshot(command, pid)
    samples = []
    first = clock()
    for _ in range(args.batches):
        start = clock()
        n = await churn(command, args)
        samples.append(dict(n=n, **elapsed(start), **await snapshot(command, pid)))
    interval = elapsed(first)
    total = args.batches * args.jobs
    probes = await counts(command, total)
    # End the job that called WeakRef.deref() before forcing collection.
    await evaluate(command, "0")
    post = []
    for _ in range(args.gc_passes):
        start = clock()
        await command("HeapProfiler.collectGarbage")
        post.append(dict(**elapsed(start), **await snapshot(command, pid)))
    after = await counts(command, total)
    if await evaluate(command, "document.body.childElementCount") != 0:
        raise RuntimeError("Field left a connected tree")
    times = sorted(sample["wall_ms"] for sample in samples)
    return dict(
        before=before, samples=samples, interval=interval, post=post,
        probes=probes, post_probes=after, collected=after[1] == 0,
        jobs_per_second=1000 * total / interval["wall_ms"],
        p95_ms=times[math.ceil(0.95 * len(times)) - 1],
        anon_delta_mib=(samples[-1]["Pss_Anon"] - before["Pss_Anon"]) / 1024,
        post_anon_delta_mib=(post[-1]["Pss_Anon"] - before["Pss_Anon"]) / 1024,
    )


async def worlds(command, args):
    frame = (await command("Page.getFrameTree"))["frameTree"]["frame"]["id"]
    info = await command("Page.createIsolatedWorld", {"frameId": frame, "worldName": "moli.probe"})
    contexts = {"main": None, "isolated": info["executionContextId"]}
    batches = min(4, args.batches)
    for name, context in contexts.items():
        await evaluate(command, f"{FIELD}('original', {args.jobs}, {args.rows})", context)
        await evaluate(command, f"{OWNERS}({json.dumps(name == 'isolated')})", context)
    for _ in range(batches):
        for context in contexts.values():
            await churn(command, args, context)

    phases = {}
    released = set()
    collected = True
    for phase, drop in (("held", None), ("drop_main", "main"), ("drop_isolated", "isolated")):
        if drop:
            await evaluate(command, "dropOwner()", contexts[drop])
            released.add(drop)
        await evaluate(command, "0")
        for _ in range(args.gc_passes):
            await command("HeapProfiler.collectGarbage")
        current = {}
        for name, context in contexts.items():
            owner = await evaluate(command, "checkOwner()", context)
            unrelated = await counts(command, batches * args.jobs, context)
            current[name] = dict(owner=owner, unrelated=unrelated)
            if name not in released and owner != [4, 4]:
                raise RuntimeError(f"missing held wrappers in {name} during {phase}: {owner}")
            if name in released and owner[1]:
                collected = False
            if unrelated[1]:
                collected = False
        alive, marker = await evaluate(
            command, "[!!peer.deref(), peer.deref()?.firstChild.marker ?? null]"
        )
        if "isolated" not in released and marker != 7:
            raise RuntimeError(f"main lost isolated tree or expando during {phase}")
        if "isolated" in released and alive:
            collected = False
        current["peer_alive"] = alive
        current["peer_marker"] = marker
        phases[phase] = current
    return dict(phases=phases, collected=collected)


def summary(row):
    label = f"{row['binary']} trial={row['trial']} {row['case']}"
    if row["case"] == "worlds":
        parts = []
        for phase, values in row["phases"].items():
            live = [values[name]["owner"][1] for name in ("main", "isolated")]
            extra = [values[name]["unrelated"][1] for name in ("main", "isolated")]
            parts.append(f"{phase} owners={live} unrelated={extra}")
        return label + " (main, isolated) " + " | ".join(parts) + f" collected={row['collected']}"
    return (
        f"{label} {row['jobs_per_second']:.2f} jobs/s p95={row['p95_ms']:.2f} ms "
        f"anon={row['anon_delta_mib']:+.1f} → {row['post_anon_delta_mib']:+.1f} MiB "
        f"alive={row['probes'][1]} → {row['post_probes'][1]}/{row['probes'][0]}"
    )


async def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("binaries", nargs="+", type=Path)
    parser.add_argument("--cases", nargs="+", choices=CASES, default=CASES)
    parser.add_argument("--layout", choices=("lazy", "realtime"), default="lazy")
    parser.add_argument("--trials", type=int, default=1)
    parser.add_argument("--batches", type=int, default=80)
    parser.add_argument("--jobs", type=int, default=4, help="trees per batch")
    parser.add_argument("--rows", type=int, default=400)
    parser.add_argument("--gc-passes", type=int, default=2, help="forced GCs per post phase")
    parser.add_argument("--jsonl", type=Path, help="write detailed records to FILE or - for stdout")
    parser.add_argument("--require-collected", action="store_true")
    args = parser.parse_args()
    if min(args.trials, args.batches, args.jobs, args.rows, args.gc_passes) < 1:
        parser.error("counts must be positive")
    binaries = [binary.resolve() for binary in args.binaries]
    hashes = {}
    for binary in binaries:
        if not binary.is_file() or not os.access(binary, os.X_OK):
            parser.error(f"not an executable: {binary}")
        with binary.open("rb") as stream:
            hashes[binary] = hashlib.file_digest(stream, "sha256").hexdigest()
    fixture = load_fixture()
    output = nullcontext(None)
    if args.jsonl == Path("-"):
        output = nullcontext(sys.stdout)
    elif args.jsonl:
        if args.jsonl.resolve() in binaries:
            parser.error("--jsonl must not overwrite a benchmark executable")
        args.jsonl.parent.mkdir(parents=True, exist_ok=True)
        output = args.jsonl.open("w", encoding="utf-8")
    failed = False
    with output as stream:
        for trial in range(1, args.trials + 1):
            for case in args.cases:
                for order, binary in enumerate(binaries if trial % 2 else binaries[::-1], 1):
                    async with fixture.page(binary, args.layout) as (command, pid):
                        if case == "worlds":
                            result = await worlds(command, args)
                        else:
                            result = await field(command, pid, case, args)
                    row = dict(
                        binary=str(binary), sha256=hashes[binary], case=case, trial=trial,
                        order=order, layout=args.layout, cpus=sorted(os.sched_getaffinity(0)),
                        batches=min(4, args.batches) if case == "worlds" else args.batches,
                        jobs=args.jobs, rows=args.rows, gc_passes=args.gc_passes, **result,
                    )
                    if stream is not None:
                        print(json.dumps(row), file=stream, flush=True)
                    if stream is not sys.stdout:
                        print(summary(row), flush=True)
                    failed |= not row["collected"]
    if args.require_collected and failed:
        raise SystemExit("unowned DOM wrappers survived forced GC")


if __name__ == "__main__":
    asyncio.run(main())
