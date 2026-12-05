#!/usr/bin/env python3
"""Compare SVG geometry and interior pixels with Chromium and optional resvg.

Run with Pillow installed:
    python scripts/svg-layout-differential.py --chromium /path/to/chrome \
        --moli target/debug/moli --resvg /path/to/resvg
"""

import argparse
import base64
import html
import json
import re
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory

from PIL import Image

WIDTH, HEIGHT = 160, 96
SVG = """<svg id="outer" xmlns="http://www.w3.org/2000/svg" width="160" height="96" viewBox="0 0 80 48">
  <defs>
    <linearGradient id="base"><stop stop-color="#f00"/><stop offset="1" stop-color="#00f"/></linearGradient>
    <linearGradient id="paint" href="#base"/>
    <clipPath id="crop"><rect x="4" y="4" width="30" height="24"/></clipPath>
    <symbol id="icon" viewBox="0 0 10 10"><path d="M0 0H10L0 10Z" fill="#064abc"/></symbol>
  </defs>
  <rect id="shaded" x="4" y="4" width="40" height="24" fill="url(#paint)" clip-path="url(#crop)"/>
  <use id="tile" href="#icon" x="50" y="16" width="20" height="20"/>
  <path id="curve" d="M6 38H24V44" fill="none" stroke="#173" stroke-width="2"/>
</svg>"""
PAGE = '<!doctype html><meta charset="utf-8"><style>body{margin:0}svg{display:block}</style>' + SVG
GEOMETRY = """(() => {
    const tile = document.getElementById('tile');
    const curve = document.getElementById('curve');
    const box = node => {
        const {x, y, width, height} = node.getBBox();
        return [x, y, width, height];
    };
    const hit = (x, y) => document.elementFromPoint(x, y)?.id;
    const matrix = curve.getScreenCTM();
    const point = curve.getPointAtLength(12);
    const before = box(tile);
    const hits = [hit(20, 18), hit(80, 18), hit(106, 40)];
    tile.setAttribute('x', '43');
    return JSON.stringify({
        curve: box(curve), length: curve.getTotalLength(), point: [point.x, point.y],
        matrix: [matrix.a, matrix.b, matrix.c, matrix.d, matrix.e, matrix.f],
        before, hits, after: box(tile), moved: hit(91, 40),
    });
})()"""
SAMPLES = {
    "gradient start": (12, 20),
    "gradient middle": (44, 24),
    "outside clip": (80, 20),
    "use interior": (107, 44),
    "outside path fill": (135, 66),
    "path stroke": (28, 76),
}


def data_url(source):
    return "data:text/html;base64," + base64.b64encode(source.encode()).decode()


def run(command):
    return subprocess.run(command, capture_output=True, check=True, timeout=40).stdout


def chromium_command(binary, profile):
    return [
        binary, "--headless", "--disable-gpu", "--no-first-run",
        "--disable-background-networking", "--hide-scrollbars",
        "--force-device-scale-factor=1", "--window-size=520,320",
        f"--user-data-dir={profile}",
    ]


def pixels(path):
    with Image.open(path) as image:
        image = image.convert("RGBA")
        background = Image.new("RGBA", image.size, "white")
        image = Image.alpha_composite(background, image).convert("RGB")
        return {name: image.getpixel(point) for name, point in SAMPLES.items()}


def compare_pixels(actual, reference, oracle):
    for name in SAMPLES:
        if any(abs(a - b) > 3 for a, b in zip(actual[name], reference[name])):
            raise AssertionError(f"{name}: Moli {actual[name]}, {oracle} {reference[name]}")


def check(moli, chromium, resvg, directory):
    fetch = [moli, "fetch", "--realtime", "--wait", "load", "--viewport", f"{WIDTH}x{HEIGHT}"]
    actual = json.loads(run(fetch + ["--eval", GEOMETRY, data_url(PAGE)]))
    result_script = (
        '<script>const output = document.createElement("pre");'
        'output.id = "oracle"; output.hidden = true; output.textContent = '
        + GEOMETRY
        + '; document.body.append(output)</script>'
    )
    dom = run(chromium_command(chromium, directory / "geometry-profile") + [
        "--dump-dom", data_url(PAGE + result_script),
    ]).decode()
    result = re.search(r'<pre id="oracle"[^>]*>(.*?)</pre>', dom, re.DOTALL)
    if result is None:
        raise RuntimeError("Chromium did not publish the geometry result")
    expected = json.loads(html.unescape(result[1]))
    if actual != expected:
        raise AssertionError(f"geometry and hits differ\nMoli: {actual}\nChromium: {expected}")
    print("Chromium geometry, transform, path metrics, and hits match")

    moli_png = directory / "moli.png"
    moli_png.write_bytes(run(fetch + ["--dump", "screenshot", data_url(PAGE)]))
    chrome_png = directory / "chromium.png"
    run(chromium_command(chromium, directory / "paint-profile") + [
        f"--screenshot={chrome_png}", data_url(PAGE),
    ])
    actual_pixels = pixels(moli_png)
    compare_pixels(actual_pixels, pixels(chrome_png), "Chromium")
    print(f"{len(SAMPLES)} interior pixels match Chromium")

    if resvg:
        svg_path = directory / "fixture.svg"
        svg_path.write_text(SVG, encoding="utf-8")
        resvg_png = directory / "resvg.png"
        run([resvg, svg_path, resvg_png])
        compare_pixels(actual_pixels, pixels(resvg_png), "resvg")
        print(f"{len(SAMPLES)} interior pixels match resvg")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--moli", type=Path, default=Path("target/debug/moli"))
    parser.add_argument("--chromium", type=Path, required=True)
    parser.add_argument("--resvg", type=Path)
    args = parser.parse_args()
    with TemporaryDirectory(prefix="moli-svg-oracles-") as directory:
        check(args.moli, args.chromium, args.resvg, Path(directory))


if __name__ == "__main__":
    main()
