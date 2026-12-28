r"""Measure detached DOM retention on Linux using fresh Moli processes.

Run with the moli-benchmark Python environment. For example,

    taskset -c 2,3 python scripts/probe-detached-subtrees.py ./base ./candidate \
        --layouts lazy realtime --cases dense sparse --trials 4 --mode paced

Each JSON line describes one process. The interval includes CDP sampling and
optional one-second gaps. Only the separate post phase requests GC. RSS,
anonymous PSS and SwapPss use KiB. V8 used heap is in bytes. WeakRef probes
sample one wrapper per 100 trees and are read only at phase boundaries.
Realtime connected controls read body geometry before taking each sample
so deferred layout stays in the measured interval. Lazy controls do no layout reads.
"""

import argparse
import asyncio
import hashlib
import json
import os
import sys
import time
from contextlib import asynccontextmanager
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from moli_benchmark.raw_cdp import connect_raw_cdp
from moli_benchmark.target_serve import start_target_serve, stop_target_serve

# Groups per batch. The attached controls keep all elements in the document.
GROUPS = {"dense": 1000, "bare": 1000, "sparse": 250, "attached": 150, "parser": 8000}

LOAD = """(kind => {
  if (!document.body) document.documentElement.appendChild(document.createElement('body'));
  const probes = [];
  globalThis.countProbes = () => [probes.length, probes.filter(w => w.deref() !== undefined).length];
  globalThis.churn = count => {
    if (kind === 'parser') {
      document.body.innerHTML = '<div><span></span><b></b></div>'.repeat(count);
      const nodes = document.body.querySelectorAll('*');
      if (nodes.length !== 3 * count) throw new Error('bad connected tree');
      for (let i = 0; i < nodes.length; ++i) nodes[i].payload = i;
      for (let i = 0; i < nodes.length; i += 300) probes.push(new WeakRef(nodes[i]));
      return count * 3;
    }
    if (kind === 'sparse') {
      document.body.innerHTML = ('<div><span></span>' + '<i></i>'.repeat(13) + '<b></b></div>').repeat(count);
      const nodes = document.body.querySelectorAll('span, b');
      if (nodes.length !== 2 * count) throw new Error('bad sparse tree');
      for (let i = 0; i < nodes.length; ++i) nodes[i].payload = new Array(96).fill(i);
      for (let i = 0; i < nodes.length; i += 200) probes.push(new WeakRef(nodes[i]));
      document.body.replaceChildren();
      return count * 16;
    }
    for (let i = 0; i < count; ++i) {
      const root = document.createElement('div');
      const left = document.createElement('span');
      const right = document.createElement('b');
      root.appendChild(left);
      root.appendChild(right);
      if (!(i % 100)) probes.push(new WeakRef(left));
      if (kind === 'attached') document.body.appendChild(root);
      if (kind !== 'bare') {
        root.payload = new Array(96).fill(i);
        left.payload = new Array(96).fill(i);
        right.payload = new Array(96).fill(i);
      }
    }
    return count * 3;
  };
})"""


@asynccontextmanager
async def page(binary, layout):
    server = start_target_serve("moli", binary, 30, extra_args=("--" + layout, "--timeout", "60"))
    try:
        client = await connect_raw_cdp(server.endpoint)
        try:
            session = None

            async def command(method, params=None):
                sid = None if method.startswith("Target.") else session
                ident = await client.send(method, params, session_id=sid)
                reply, messages = await client.recv_until_id(ident, timeout=60, method=method)
                for msg in messages:
                    if msg.get("method") == "Runtime.exceptionThrown":
                        raise RuntimeError(msg)
                return reply["result"]

            target = (await command("Target.createTarget", {"url": "about:blank"}))["targetId"]
            info = await command("Target.attachToTarget", {"targetId": target, "flatten": True})
            session = info["sessionId"]
            await command("Runtime.enable")
            yield command, server.process.pid
            await command("Target.closeTarget", {"targetId": target})
        finally:
            await client.websocket.close()
    finally:
        result = stop_target_serve(server)
        if not result["cleanup_complete"] or result["errors"]:
            raise RuntimeError(result)


async def sample(binary, layout, case, mode, batches, groups):
    async with page(binary, layout) as (command, pid):

        async def js(expression):
            result = await command(
                "Runtime.evaluate",
                {"expression": expression, "returnByValue": True, "awaitPromise": True},
            )
            if "exceptionDetails" in result:
                raise RuntimeError(result)
            return result["result"].get("value")

        async def snapshot():
            heap = await command("Runtime.getHeapUsage")
            fields = {"Rss", "Pss_Anon", "SwapPss"}
            memory = {}
            for line in Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines():
                key, _, value = line.partition(":")
                if key in fields:
                    memory[key] = int(value.split()[0])
            if memory.keys() != fields:
                raise RuntimeError(f"missing smaps_rollup data for {pid}")
            return {**memory, "v8used": heap["usedSize"]}

        def clock():
            # Linux MAKE_PROCESS_CPUCLOCK(pid, CPUCLOCK_SCHED) covers all threads.
            return time.perf_counter_ns(), time.clock_gettime_ns((~pid << 3) | 2)

        def elapsed(start):
            wall, cpu = clock()
            return {"wall_ms": (wall - start[0]) / 1e6, "cpu_ms": (cpu - start[1]) / 1e6}

        await js(LOAD + f"('{case}')")
        connected = case in {"parser", "attached"}
        before = await snapshot()
        samples = []
        first = clock()
        for _ in range(batches):
            start = clock()
            n = await js(f"churn({groups})")
            if connected and layout == "realtime":
                await js("document.body.getBoundingClientRect().width")
            tick = elapsed(start)
            if mode == "paced":
                await asyncio.sleep(1)
            samples.append(dict(n=n, **tick, **await snapshot()))
        interval = elapsed(first)
        probes = await js("countProbes()")
        # Finish the task which called deref before requesting collection.
        await js("0")
        post = []
        for _ in range(2):
            start = clock()
            await command("HeapProfiler.collectGarbage")
            post.append(dict(**elapsed(start), **await snapshot()))
        post_probes = await js("countProbes()")
        expected = groups * batches if connected else 0
        if await js("document.body.childElementCount") != expected:
            raise RuntimeError("unexpected connected tree count")
        if probes[0] != batches * ((groups + 99) // 100):
            raise RuntimeError("unexpected probe count")
        if connected and post_probes[0] != post_probes[1]:
            raise RuntimeError("lost an attached wrapper")
        return dict(
            before=before,
            samples=samples,
            interval=interval,
            post=post,
            probes=probes,
            post_probes=post_probes,
        )


async def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("binaries", type=Path, nargs="+")
    parser.add_argument("--cases", nargs="+", choices=GROUPS, default=["dense", "sparse"])
    parser.add_argument("--layouts", nargs="+", choices=["realtime", "lazy"], default=["realtime"])
    parser.add_argument("--mode", choices=["burst", "paced"], default="burst")
    parser.add_argument("--trials", type=int, default=1)
    parser.add_argument("--batches", type=int, help="default 12, or 24 in paced mode. Parser runs once")
    parser.add_argument("--groups", type=int, help=f"trees per batch, defaults {GROUPS}")
    args = parser.parse_args()
    if any(n is not None and n < 1 for n in (args.trials, args.batches, args.groups)):
        parser.error("counts must be positive")
    if "parser" in args.cases and args.batches not in (None, 1):
        parser.error("the connected parser control requires a single batch")
    binaries = [b.resolve() for b in args.binaries]
    hashes = {}
    for exe in binaries:
        with exe.open("rb") as f:
            hashes[exe] = hashlib.file_digest(f, "sha256").hexdigest()
    default_batches = args.batches or (24 if args.mode == "paced" else 12)
    for trial in range(1, args.trials + 1):
        for layout in args.layouts:
            for case in args.cases:
                groups = args.groups or GROUPS[case]
                batches = 1 if case == "parser" else default_batches
                for order, exe in enumerate(binaries if trial % 2 else binaries[::-1], start=1):
                    result = await sample(exe, layout, case, args.mode, batches, groups)
                    row = dict(
                        binary=exe.name,
                        sha256=hashes[exe],
                        layout=layout,
                        case=case,
                        mode=args.mode,
                        trial=trial,
                        order=order,
                        cpus=sorted(os.sched_getaffinity(0)),
                        **result,
                    )
                    print(json.dumps(row), flush=True)


if __name__ == "__main__":
    asyncio.run(main())
