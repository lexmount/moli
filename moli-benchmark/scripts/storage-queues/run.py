#!/usr/bin/env python3
"""Measure identical JS work on Linux with a fresh process for every phase."""

import argparse
import hashlib
import itertools
import json
import os
import platform
import random
import tempfile
import time
from pathlib import Path

from pipe import Browser, clock, server

HERE = Path(__file__).resolve().parent
WORK = "(" + (HERE / "work.js").read_text().strip().removesuffix(";") + ")"
CASES = {
    "idle": ["idle"],
    "empty": ["empty"],
    "web": ["web", "reload"],
    "buckets": ["buckets"],
    "hot": ["hot"],
    "idb": ["idb"],
    "catalog": ["seed", "catalog"],
    "cache": ["write", "cold", "read"],
    "big": ["writebig", "coldbig", "readbig"],
    "fanout": ["fanout"],
    "async_file": ["async_file"],
    "sync_file": ["sync_file"],
    "mix": ["mix"],
    "service": ["service", "sw_restore", "sw_unregister"],
    "session": ["session"],
    "quota": ["quota"],
}


def getload():
    stat = Path("/proc/stat").read_text().splitlines()[0].split()[1:]
    return [int(x) for x in stat]


def pressure():
    return [
        int(r.split("total=")[1])
        for r in Path("/proc/pressure/io").read_text().splitlines()
    ]


def meta(bin):
    with open(bin, "rb") as f:
        return {
            "path": str(bin),
            "sha256": hashlib.file_digest(f, "sha256").hexdigest(),
            "size": bin.stat().st_size,
        }


def profile(path):
    sizes = [p.stat() for p in path.rglob("*") if p.is_file()]
    return {
        "profile_kib": sum(p.st_size for p in sizes) / 1024,
        "allocated_kib": sum(p.st_blocks for p in sizes) / 2,
        "profile_files": len(sizes),
    }


def exercise(bin, case, root, s, url):
    with tempfile.TemporaryDirectory(dir=root) as tmp:
        tmp = Path(tmp)
        path = tmp / "profile"
        for mode in CASES[case]:
            s.offline = False
            s.requests.clear()
            before = getload()
            press = pressure()
            now = time.time()
            if mode in ("service", "sw_restore", "sw_unregister"):
                from sw import fetch

                detail = fetch(bin, mode, path, s, url, WORK, root)
                detail.update(profile(path))
                detail["io_stall_fraction"] = (pressure()[1] - press[1]) / (
                    (time.time() - now) * 1e6
                )
                yield dict(case=mode, **detail)
                continue
            with Browser(bin, None if mode == "idle" else path, root) as b:
                if mode == "idle":
                    time.sleep(0.5)
                else:
                    b.navigate(url + "/")
                    t = clock()
                    if mode == "session":
                        sessions = []
                        api = 0
                        for page in range(10):
                            if page:
                                b.navigate(url + "/")
                            sessions.append(b.session)
                            st = clock()
                            res = b.evaluate(
                                """(() => {
                              const fill='s'.repeat(4096);
                              for(let j=0;j<512;j++)sessionStorage.setItem('v'+j,fill+j+'-'+INDEX);
                              return sessionStorage.length;
                            })()""".replace("INDEX", str(page))
                            )
                            api += clock() - st
                            if res != 512:
                                raise ValueError(res)
                        b.out["ten_pages_ms"] = clock() - t
                        b.out["write_pages_ms"] = api
                        time.sleep(0.4)
                        for i, session in enumerate(sessions):
                            b.session = session
                            assert (
                                b.evaluate(
                                    f"sessionStorage.getItem('v511') === 's'.repeat(4096)+'511-{i}'"
                                )
                                is True
                            )
                    elif mode != "empty":
                        detail = b.evaluate(WORK + "(" + json.dumps(mode) + ")")
                        b.out["api_ms"] = clock() - t
                        if not isinstance(detail, dict) or not detail:
                            raise ValueError(detail)
                        b.out.update(detail)
                        if mode == "quota":
                            method = "Storage.getUsageAndQuota"
                            params = {"origin": url}

                            def validate(msg):
                                if (
                                    not msg.get("usage", 0) > 0
                                    or msg.get("quota", 0) < msg["usage"]
                                ):
                                    raise ValueError(msg)

                            validate(b.cmd(method, params))
                            elapsed = []
                            t = clock()
                            for i in range(96):
                                st = clock()
                                validate(b.cmd(method, params))
                                elapsed.append(clock() - st)
                            b.out["serial_ms"] = clock() - t
                            b.out["serial_p95_ms"] = sorted(elapsed)[91]
                            b.out["serial_p99_ms"] = max(elapsed)
                            pending = set()
                            t = clock()
                            for i in range(96):
                                b.send(method, params)
                                pending.add(b.seq)
                            while pending:
                                reply = b.receive()
                                if "id" not in reply:
                                    continue
                                validate(reply.get("result", reply))
                                pending.remove(reply["id"])
                            b.out["parallel_ms"] = clock() - t
            elapsed = time.time() - now
            after = getload()
            b.out.update(profile(path))
            b.out["server_requests"] = len(s.requests)
            b.out["sw_script_gets"] = s.requests.count("/sw.js")
            b.out["active_ms"] = b.out["wall_ms"] - b.out["sampling_ms"]
            b.out["busy_fraction"] = 1 - (after[3] - before[3]) / max(
                1, sum(after) - sum(before)
            )
            b.out["io_wait_fraction"] = (after[4] - before[4]) / max(
                1, sum(after) - sum(before)
            )
            b.out["io_stall_fraction"] = (pressure()[1] - press[1]) / (elapsed * 1e6)
            if mode != "idle":
                b.out["to_result_ms"] = b.out["to_load_ms"] + b.out.get("api_ms", 0)
            yield dict(case=mode, **b.out)


def run():
    p = argparse.ArgumentParser()
    p.add_argument("bin", type=Path)
    p.add_argument("directory", type=Path)
    p.add_argument("--rounds", type=int, default=6)
    p.add_argument("--warmup", type=int, default=1)
    p.add_argument("--cases", nargs="+", choices=CASES, default=list(CASES))
    p.add_argument("--versions", nargs="+", default=["main", "candidate"])
    p.add_argument("--seed", type=int, default=4845)
    p.add_argument("--smoke", action="store_true")
    args = p.parse_args()
    if (
        args.rounds < 1
        or args.warmup < 0
        or not 1 <= len(args.versions) <= 3
        or len(set(args.versions)) != len(args.versions)
    ):
        p.error("choose one to three distinct binaries and at least one measured round")
    if not __debug__:
        p.error("the workload needs Python assertions enabled")
    root = args.directory.resolve()
    root.mkdir(exist_ok=True, parents=True)
    s, url = server()
    rng = random.Random(args.seed)
    bins = {v: (args.bin / v).resolve() for v in args.versions}
    info = {
        "kernel": platform.release(),
        "python": platform.python_version(),
        "cpus": sorted(os.sched_getaffinity(0)),
        "pid": os.getpid(),
        "start": time.time(),
        "seed": args.seed,
        "rounds": args.rounds,
        "warmup": args.warmup,
        "cases": args.cases,
        "origin": url,
        "binaries": {k: meta(v) for k, v in bins.items()},
    }
    with open(root / "run.json", "x") as out:
        json.dump(info, out, indent=2)
    perms = list(itertools.permutations(bins))
    rng.shuffle(perms)
    # Each complete group of six rounds balances three binaries at every position.
    with open(root / "raw.jsonl", "x") as out:
        for i in range(-args.warmup, args.rounds):
            cases = list(args.cases)
            if i >= 0:
                rng.shuffle(cases)
            for case in cases:
                order = perms[(i + list(CASES).index(case)) % len(perms)]
                for pos, version in enumerate(order):
                    try:
                        for obs in exercise(bins[version], case, root, s, url):
                            entry = dict(
                                pair=i + 1,
                                pos=pos + 1,
                                version=version,
                                time=time.time(),
                                load1=os.getloadavg()[0],
                                **obs,
                            )
                            print(json.dumps(entry), file=out, flush=True)
                            print(
                                i + 1,
                                version,
                                obs["case"],
                                *(
                                    f"{k}={obs[k]:.2f}"
                                    for k in (
                                        "api_ms",
                                        "wall_ms",
                                        "cpu_ms",
                                        "peak_kib",
                                        "exit_ms",
                                    )
                                    if k in obs
                                ),
                                flush=True,
                            )
                    except Exception as e:
                        print("ERROR", i + 1, version, case, str(e)[:800], flush=True)
                        if not args.smoke:
                            raise
    s.shutdown()
    s.server_close()


if __name__ == "__main__":
    run()
