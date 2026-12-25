#!/usr/bin/env python3
"""Compare native WebGL drivers on Linux using fresh Moli processes.

    cargo build --locked --release -p moli --features webgl
    MOLI_WEBGL_BACKEND=vrooom VK_DRIVER_FILES=/path/to/vrooom_icd.json \
        target/release/moli serve --realtime
    uv run scripts/benchmark-webgl.py target/release/moli \
        --lavapipe /usr/share/vulkan/icd.d/lvp_icd.json --vrooom /path/to/vrooom_icd.json

Pass manifests from trusted driver builds. Each is loaded as native code.
"""

# /// script
# requires-python = ">=3.10"
# dependencies = ["pillow>=11"]
# ///
import argparse
import io
import json
import math
import os
import subprocess
import time
from itertools import pairwise
from pathlib import Path
from statistics import median
from urllib.parse import quote

from PIL import Image

DRAW = Path(__file__).with_name("fixtures").joinpath("webgl-realtime.js").read_text()
DOM = """(() => {
    document.body.innerHTML = '<div style="display:flex;flex-wrap:wrap;width:512px">' +
        '<div style="width:32px;height:16px">abc</div>'.repeat(2048) + '</div>';
    const row = document.body.firstChild;
    if (row.offsetHeight !== 2048) throw Error("initial layout");
    const start = performance.now();
    row.style.width = "1024px";
    if (row.offsetHeight !== 1024) throw Error("relayout");
    return performance.now() - start;
})()"""
EMPTY = "data:text/html," + quote('<!doctype html><body style="margin:0">')
SCREEN = EMPTY + quote(f"<script>{DRAW}(1024,512,0)</script>")


def run(exe, env, *args):
    start = time.perf_counter_ns()
    result = subprocess.run(
        [exe, "fetch", "--realtime", "--viewport", "1024x512", *args],
        capture_output=True,
        check=False,
        env=env,
        timeout=60,
    )
    elapsed = (time.perf_counter_ns() - start) / 1e6
    if result.returncode:
        raise RuntimeError(result.stderr.decode(errors="replace"))
    return elapsed, result


def probe(exe, env, name, out):
    # A facade or the wrong system driver must never produce a timing result.
    _, result = run(
        exe,
        dict(env, VK_LOADER_DEBUG="driver"),
        "--eval",
        f'{DRAW}(64,32,3,"webgl")',
        EMPTY,
    )
    (out / f"{name}.log").write_bytes(result.stderr)
    expected = "llvmpipe" if name == "lavapipe" else "VROOOM"
    renderer = json.loads(result.stdout)["renderer"]
    if expected not in renderer:
        raise RuntimeError(f"Could not confirm {name} in the ANGLE renderer")
    return renderer


def measure(exe, env, frames, renderer):
    metrics, samples = {}, {}
    for width in (256, 1024):
        _, result = run(
            exe, env, "--eval", f"{DRAW}({width},{width // 2},{frames})", EMPTY
        )
        data = json.loads(result.stdout)
        if data["renderer"] != renderer:
            raise RuntimeError("WebGL 2 used a different driver from WebGL 1")
        times = data["times"]
        if len(times) != frames + 1 or times[-1] <= times[0]:
            raise RuntimeError("Invalid WebGL frame timestamps")
        samples[width] = times
        # performance.now() has a 100 us resolution. Average the whole interval.
        metrics[f"frame_{width}"] = (times[-1] - times[0]) / frames
        if width == 1024:
            deltas = sorted(round(b - a, 3) for a, b in pairwise(times))
            metrics["p95_1024"] = deltas[math.ceil(0.95 * frames) - 1]
            metrics["first_1024"] = data["first"]
            metrics["context_1024"] = data["context"]
            metrics["setup_draw"] = data["first"] - data["context"]

    metrics["process_png"], result = run(exe, env, "--dump", "screenshot", SCREEN)
    image = Image.open(io.BytesIO(result.stdout)).convert("RGBA")
    row = bytes([0, 255, 0, 255]) * 512 + bytes([255, 0, 0, 255]) * 512
    if image.size != (1024, 512) or image.tobytes() != row * 512:
        raise RuntimeError("Incorrect screenshot pixels")
    _, dom = run(exe, env, "--eval", DOM, EMPTY)
    metrics["dom"] = json.loads(dom.stdout)
    return {
        "ms": metrics,
        "timestamps": samples,
        "renderer": renderer,
    }, result.stdout


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("moli", type=Path)
    parser.add_argument("--lavapipe", type=Path, required=True)
    parser.add_argument("--vrooom", type=Path, required=True)
    parser.add_argument("--rounds", type=int, default=12)
    parser.add_argument("--frames", type=int, default=200)
    parser.add_argument("--out", type=Path, default=Path("target/webgl-realtime"))
    args = parser.parse_args()
    if args.rounds < 1 or args.frames < 1:
        parser.error("rounds and frames must be positive")
    args.out.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    for key in ("VK_DRIVER_FILES", "VK_ICD_FILENAMES"):
        env.pop(key, None)
    lvp = str(args.lavapipe.resolve(strict=True))
    vrooom = str(args.vrooom.resolve(strict=True))
    drivers = {
        "lavapipe": dict(
            env, MOLI_WEBGL_BACKEND="vulkan", VK_DRIVER_FILES=lvp, VK_ICD_FILENAMES=lvp
        ),
        "vrooom": dict(
            env, MOLI_WEBGL_BACKEND="vrooom", VK_DRIVER_FILES=vrooom, VK_ICD_FILENAMES=vrooom
        ),
    }
    renderers = {}
    for name, config in drivers.items():
        renderers[name] = probe(args.moli, config, name, args.out)
        # Warm persistent caches for both shader sizes before comparing
        # fresh processes. Each timed process still creates its own context.
        measure(args.moli, config, 3, renderers[name])

    # A valid manifest for a different driver must also be rejected.
    _, wrong = run(
        args.moli,
        dict(drivers["vrooom"], VK_DRIVER_FILES=lvp, VK_ICD_FILENAMES=lvp),
        "--eval",
        '!!document.createElement("canvas").getContext("webgl2")',
        EMPTY,
    )
    if json.loads(wrong.stdout) is not False:
        raise RuntimeError("VROOOM silently accepted an unrelated ICD")

    rounds = []
    for i in range(args.rounds):
        pair, images = {}, {}
        for name in reversed(drivers) if i % 2 else drivers:
            pair[name], images[name] = measure(
                args.moli, drivers[name], args.frames, renderers[name]
            )
            (args.out / f"{name}.png").write_bytes(images[name])
        if images["lavapipe"] != images["vrooom"]:
            raise RuntimeError("Screenshot PNG bytes differ")
        rounds.append(pair)
    (args.out / "timings.json").write_text(json.dumps(rounds))
    summarize(rounds)


def summarize(rounds):
    print("Median (ms)     Lavapipe    VROOOM     L/V    VROOOM wins")
    for metric in rounds[0]["lavapipe"]["ms"]:
        # Subtracting two performance.now() readings can break an exact tie
        # by a fraction of a nanosecond.
        values = [
            [round(pair[d]["ms"][metric], 7) for pair in rounds]
            for d in ("lavapipe", "vrooom")
        ]
        a, b = map(median, values)
        wins = sum(y < x for x, y in zip(*values, strict=True))
        print(f"{metric:14} {a:9.3f} {b:9.3f} {a / b:7.2f}x {wins:5}/{len(rounds)}")


if __name__ == "__main__":
    main()
