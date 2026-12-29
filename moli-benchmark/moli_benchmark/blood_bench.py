"""Run blood-bench with the pinned browser-benchmark Field workload."""

from __future__ import annotations

import json
import math
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from statistics import median
from typing import Any

from .artifacts import write_csv, write_json
from .config import PROJECT_ROOT, reserve_port
from .process import run_process
from .versions import sha256_file

ROOT = PROJECT_ROOT / "blood-bench"
REVISION = "8bdfc9f1078e11a473821ff9eaad99c307caf812"
CATALOG = tuple(f"fixtures/{n}.{ext}" for n in range(1, 6) for ext in ("html", "json"))
TASKS = ("books", "dom", "api", "click")
PLAN = [
    (task, r, w)
    for r in range(5)
    for task in (*TASKS, "batch")
    for w in (range(16) if task == "batch" else [None])
]
REQUESTS = {"catalog": 25, "rows": 5, "api": 120, "lot": 320}
METRICS = (
    "jobs_s",
    "wave_p95_ms",
    "cycle_ms",
    "books_ms",
    "dom_ms",
    "api_ms",
    "click_ms",
    "capture_ms",
)
PA_KEYS = ("MOLI_PA_THREAD_CACHE", "MOLI_PA_RENDERER_34")


def _positive(value: Any) -> bool:
    return type(value) in (int, float) and math.isfinite(value) and value > 0


def score(raw: Path, engine: str) -> tuple[dict, list[float]]:
    """Only score a complete process. Field uses nearest-rank P95 over 80 waves."""
    data = json.loads((raw / "metrics.json").read_text(encoding="utf-8"))
    if not isinstance(data, dict) or not _positive(data.get("elapsed")):
        raise ValueError("blood-bench did not complete")
    if data.get("error") or data.get("launchError"):
        raise ValueError(data.get("error") or data["launchError"])
    if (data["key"], data["rounds"], data["waves"], data["viewport"]) != (
        engine,
        5,
        16,
        [1280, 720],
    ):
        raise ValueError("Unexpected engine, workload size or viewport")
    if data["requests"] != REQUESTS:
        raise ValueError(f"Unexpected blood-bench request counts {data['requests']}")
    events = data["events"]
    if [(e["task"], e["r"], e.get("w")) for e in events] != PLAN:
        raise ValueError("Incomplete or out-of-order blood-bench events")
    for e in events:
        if e["ok"] is not True or not _positive(e["ms"]) or e["ms"] > data["elapsed"]:
            raise ValueError(f"Invalid blood-bench result {e}")
    frames = data["frames"]
    if len(frames) != 4 or any(
        f["t"] != i
        or f["ok"] is not True
        or not _positive(f["captureMs"])
        or not (raw / f"frame-{i}.png").is_file()
        for i, f in enumerate(frames)
    ):
        raise ValueError("Expected four validated dashboard frames")

    times = {
        name: [e["ms"] for e in events if e["task"] == name]
        for name in (*TASKS, "batch")
    }
    waves = times["batch"]
    # WebGL is a separate, post-capture probe. Keep its outcome out of jobs/s.
    gl = data.get("graphics") or {}
    graphics = gl.get("error") or (
        "valid pixels"
        if gl.get("valid") == 25 and gl.get("unique", 0) > 1
        else "unverified pixels"
    )
    return {
        "started": data["started"],
        "checks": len(events),
        "frames": len(frames),
        "jobs": 320,
        "jobs_s": 320_000 / sum(waves),
        "wave_p95_ms": sorted(waves)[75],
        "cycle_ms": median(sum(times[t][i] for t in TASKS) for i in range(5)),
        **{f"{t}_ms": median(times[t]) for t in TASKS},
        "capture_ms": median(f["captureMs"] for f in frames),
        "graphics": graphics,
    }, waves


def launch_order(names: list[str], index: int) -> list[str]:
    """Rotate the first engine after each pair of forward and reverse runs."""
    offset = (index // 2) % len(names)
    order = names[offset:] + names[:offset]
    return order if index % 2 == 0 else order[::-1]


def _cpu() -> tuple[int, int]:
    ticks = [
        int(v) for v in Path("/proc/stat").read_text().splitlines()[0].split()[1:9]
    ]
    return sum(ticks), ticks[3] + ticks[4]


def _idle(before: tuple[int, int]) -> float:
    total, idle = _cpu()
    return round(100 * (idle - before[1]) / max(1, total - before[0]), 2)


def _wait_quiet() -> None:
    for _ in range(35):
        before = _cpu()
        time.sleep(0.85)
        if _idle(before) >= 92:
            return
    raise RuntimeError("CPU idle remained below 92% for 30 seconds")


def _launch(
    folder: Path,
    engine: str,
    binary: Path,
    timeout: float,
    cpus: str | None,
    quiet: bool,
) -> tuple[dict, list[float]]:
    with tempfile.TemporaryDirectory() as home, reserve_port() as port:
        env = {
            "HOME": home,
            "XDG_RUNTIME_DIR": home,
            "LANG": "C.UTF-8",
            "PATH": os.environ["PATH"],
        }
        if engine == "moli":
            env.update({key: os.environ[key] for key in PA_KEYS if key in os.environ})
        command = [
            "xvfb-run",
            "-a",
            "-s",
            "-screen 0 1600x1000x24",
            "dbus-run-session",
            "--",
            "node",
            str(ROOT / "driver/measure.mjs"),
            engine,
            str(folder),
            "5",
            "16",
            str(binary),
            str(port.port),
        ]
        if cpus:
            command = ["taskset", "-c", cpus, *command]
        if quiet:
            _wait_quiet()
        port.release_socket()
        before = _cpu()
        result = run_process(
            command,
            # The pinned Field scripts read fixtures relative to the working directory.
            cwd=ROOT,
            env=env,
            timeout_seconds=timeout,
            sample_resources=False,
        )
        idle = _idle(before)
        (folder / "stdout.log").write_bytes(result.stdout)
        (folder / "stderr.log").write_bytes(result.stderr)
        if result.timed_out:
            raise RuntimeError(f"blood-bench timed out after {timeout}s")
        if result.returncode:
            raise RuntimeError(
                f"blood-bench driver exited with {result.returncode}, see {folder / 'stderr.log'}"
            )
        row, waves = score(folder / engine, engine)
        return {**row, "cpu_idle_pct": idle}, waves


def _binaries(
    matrix: dict, targets: tuple[str, ...], variants: list[str]
) -> dict[str, Path]:
    binaries = {}
    for target in targets:
        if target not in ("moli", "chrome"):
            raise ValueError(
                f"Unsupported blood-bench target {target!r}, choose moli or chrome"
            )
        path = matrix[target].get("path")
        if not path:
            raise ValueError(
                f"Missing blood-bench target {target}, set --{target}-bin or select --target moli"
            )
        binaries[target] = Path(path)
    for variant in variants:
        name, _, path = variant.partition("=")
        if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_-]*", name) or not path:
            raise ValueError("--blood-bench-variant requires NAME=PATH")
        if name in binaries or name in ("moli", "chrome", "chromium"):
            raise ValueError(f"Duplicate or reserved blood-bench variant {name!r}")
        binaries[name] = Path(path).expanduser().resolve()
    for binary in binaries.values():
        if not binary.is_file() or not os.access(binary, os.X_OK):
            raise ValueError(f"blood-bench needs an executable file at {binary}")
    return binaries


def aggregate(names: list[str], rows: list[dict]) -> dict:
    valid = {
        name: {r["run"]: r for r in rows if r["target"] == name and r["status"] == "ok"}
        for name in names
    }
    engines = {}
    for name, samples in valid.items():
        engines[name] = {
            "valid_runs": len(samples),
            "graphics": sorted({s["graphics"] for s in samples.values()}),
            **{
                key: median(s[key] for s in samples.values()) if samples else None
                for key in METRICS
            },
        }
    comparisons = []
    for reference in ("chrome", "moli"):
        if reference not in valid:
            continue
        for name, samples in valid.items():
            if name == reference or name == "chrome":
                continue
            common = sorted(samples.keys() & valid[reference].keys())
            ratios = [
                samples[i]["jobs_s"] / valid[reference][i]["jobs_s"] for i in common
            ]
            comparisons.append(
                {
                    "target": name,
                    "reference": reference,
                    "pairs": len(common),
                    "wins": sum(x > 1 for x in ratios),
                    "gain_pct": median((x - 1) * 100 for x in ratios)
                    if ratios
                    else None,
                }
            )
    failures = sum(r["status"] == "failed" for r in rows)
    return {
        "engines": engines,
        "comparisons": comparisons,
        "total_failures": failures,
        "gate_failures": failures,
        "excluded": sum(r["status"] == "excluded" for r in rows),
    }


def _dependencies(cpus: str | None) -> dict[str, str]:
    if not sys.platform.startswith("linux"):
        raise RuntimeError("blood-bench requires Linux procfs, Xvfb and D-Bus")
    for tool in ["node", "xvfb-run", "dbus-run-session"] + (
        ["taskset"] if cpus else []
    ):
        if not shutil.which(tool):
            raise RuntimeError(f"Missing blood-bench dependency {tool}")
    node = subprocess.check_output(["node", "--version"], text=True, timeout=5).strip()
    if int(node.removeprefix("v").split(".")[0]) < 22:
        raise RuntimeError(f"blood-bench requires Node 22 or newer, found {node}")
    dependencies = json.loads((ROOT / "package.json").read_text())["dependencies"]
    for package, version in dependencies.items():
        manifest = ROOT / "node_modules" / package / "package.json"
        if (
            not manifest.is_file()
            or json.loads(manifest.read_text())["version"] != version
        ):
            raise RuntimeError(
                f"blood-bench needs {package} {version}. Run `npm ci --prefix {ROOT}`"
            )
    return {"node": node, **dependencies}


def run_blood_bench_suite(
    *,
    output_dir: Path,
    target_matrix: dict,
    targets: tuple[str, ...],
    runs: int,
    timeout_seconds: float,
    variants: list[str],
    cpus: str | None,
    quiet: bool,
) -> dict:
    if runs < 1 or not math.isfinite(timeout_seconds) or timeout_seconds <= 0:
        raise ValueError("blood-bench requires positive --runs and --timeout")
    binaries = _binaries(target_matrix, targets, variants)
    dependencies = _dependencies(cpus)
    names = list(binaries)
    root = output_dir.resolve() / "blood-bench"
    root.mkdir(parents=True, exist_ok=False)
    config = {
        "revision": REVISION,
        "cpus": cpus,
        "quiet": quiet,
        "dependencies": dependencies,
        "moli_env": {key: os.environ[key] for key in PA_KEYS if key in os.environ},
        "binaries": {
            name: {"path": str(p), "sha256": sha256_file(p)}
            for name, p in binaries.items()
        },
        "files": {
            str(p.relative_to(ROOT)): sha256_file(p)
            for p in [
                *(ROOT / name for name in CATALOG),
                ROOT / "package-lock.json",
                ROOT / "site.mjs",
                *sorted((ROOT / "driver").glob("*.mjs")),
            ]
        },
    }
    write_json(root / "inputs.json", config)
    rows, batches = [], []
    attempts = 3 if quiet else 1
    for run in range(1, runs + 1):
        for name in launch_order(names, run - 1):
            engine = "chromium" if name == "chrome" else "moli"
            for attempt in range(1, attempts + 1):
                folder = root / "raw" / f"{run:03d}-{name}-{attempt}"
                folder.mkdir(parents=True)
                row = {
                    "run": run,
                    "target": name,
                    "attempt": attempt,
                    "raw": str(folder.relative_to(root)),
                }
                try:
                    sample, waves = _launch(
                        folder, engine, binaries[name], timeout_seconds, cpus, quiet
                    )
                    row.update(sample)
                    if quiet and sample["cpu_idle_pct"] < 91:
                        row["status"] = "excluded" if attempt < attempts else "failed"
                        row["error"] = "CPU idle below 91%"
                    else:
                        row["status"] = "ok"
                        batches.extend(
                            {"run": run, "target": name, "wave": i, "ms": ms}
                            for i, ms in enumerate(waves, 1)
                        )
                except (
                    OSError,
                    KeyError,
                    ValueError,
                    TypeError,
                    RuntimeError,
                ) as error:
                    row.update(status="failed", error=str(error))
                rows.append(row)
                write_json(folder / "result.json", row)
                message = row.get("error") or f"{row['jobs_s']:.2f} jobs/s"
                print(
                    f"blood-bench {run}/{runs} {name} {row['status']}  {message}",
                    file=sys.stderr,
                    flush=True,
                )
                if row["status"] != "excluded":
                    break

    summary = {
        "suite": "blood-bench",
        "runs": runs,
        "timeout_seconds": timeout_seconds,
        "cases": [*TASKS, "batch"],
        "inputs": config,
        **aggregate(names, rows),
    }
    write_csv(root / "runs.csv", rows)
    write_csv(root / "waves.csv", batches)
    write_csv(root / "paired.csv", summary["comparisons"])
    write_json(root / "summary.json", summary)
    for name, engine in summary["engines"].items():
        if engine["valid_runs"]:
            print(
                f"blood-bench median {name}  {engine['jobs_s']:.2f} jobs/s  "
                f"wave P95 {engine['wave_p95_ms']:.2f} ms",
                file=sys.stderr,
            )
    return summary
