#!/usr/bin/env python3
"""Run the same pinned Three.js scenes in both Moli layout policies and Chromium.

Usage: uv run scripts/check-three-webgl.py target/debug/moli --out target/three
The SwiftShader option is only used for the fixed, local test pages.
"""

# /// script
# requires-python = ">=3.10"
# dependencies = ["pillow>=11"]
# ///
import argparse
import hashlib
import html
import io
import json
import os
import re
import subprocess
import tarfile
import tempfile
import threading
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from PIL import Image, ImageChops, ImageStat

FIXTURE = Path(__file__).parent / "fixtures" / "three-webgl.html"
THREE_SHA = "ad66d724565ee29a2467277fa84daa5ed0211d6b8d446e9ef29f6bae0cd14144"


# Examples stay unmodified and use the same release as the npm modules.
EXAMPLES = {
    "webgl_geometry_cube.html": "3c2b5ad8fafd73eea2bd086f70b9ce1d772327467e4cf6858d001cc9a96f1030",
    "webgl_geometry_colors.html": "aa1b9b893116e0bb644684fae044d47f6c925058f677eed548e5f20d7e6b8b2a",
    "webgl_buffergeometry.html": "2b66637edcce2c7b3384e3f7c2b015a1b3ba997b53df476606b5e76f4787e872",
    "webgl_instancing_dynamic.html": "834df15b2ac5a3ba02d32ecfdcb2fdc248c919c899f75ec07a4ce9f840e3274f",
    "webgl_shadowmap_pointlight.html": "b75e9e71a63dd99751b70700dc587fbe3f02f91c3595027a3178a947664a65e4",
    "main.css": "57bbd270f4befef0dc767537cd803c30cab549f84aac1bbe86c748520bdfc3fe",
    "textures/crate.gif": "a890f0a89eadc083cb39bfbe597c1395d7acf47a19f673b5643d4a9c174ea52f",
    "textures/edge3.jpg": "ca3f16b403df2dfcf9e6e5e1f302b2f8f563d0ce73fa588d9a598d9477cb8b2c",
}


def add_examples(files, tar, directory):
    mime = {
        ".css": "text/css",
        ".gif": "image/gif",
        ".jpg": "image/jpeg",
        ".html": "text/html",
    }
    for name, sha in EXAMPLES.items():
        if directory:
            data = (directory / name).read_bytes()
        else:
            url = f"https://raw.githubusercontent.com/mrdoob/three.js/r180/examples/{name}"
            with urllib.request.urlopen(url, timeout=60) as response:
                data = response.read()
        if hashlib.sha256(data).hexdigest() != sha:
            raise ValueError(f"Unexpected r180 example file {name}")
        files["/examples/" + name] = (mime[Path(name).suffix], data)
    for name in ("three.module.js", "three.core.js"):
        files["/build/" + name] = files["/" + name]
    for name in (
        "libs/stats.module.js",
        "libs/tween.module.js",
        "controls/OrbitControls.js",
        "environments/RoomEnvironment.js",
    ):
        path = "/examples/jsm/" + name
        files[path] = ("text/javascript", tar.extractfile("package" + path).read())


def fixtures(opts):
    package = opts.package
    if package:
        data = package.read_bytes()
    else:
        with urllib.request.urlopen(
            "https://registry.npmjs.org/three/-/three-0.180.0.tgz", timeout=60
        ) as response:
            data = response.read()
    if hashlib.sha256(data).hexdigest() != THREE_SHA:
        raise ValueError("Unexpected Three.js archive")
    files = {
        "/": ("text/html", FIXTURE.read_bytes()),
        "/empty": ("text/html", b"<body>"),
        "/animation": (
            "text/html",
            FIXTURE.with_name("three-animation.html").read_bytes(),
        ),
    }
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as tar:
        for name in ["three.module.js", "three.core.js"]:
            files["/" + name] = (
                "text/javascript",
                tar.extractfile("package/build/" + name).read(),
            )
        if opts.official or opts.examples_dir:
            add_examples(files, tar, opts.examples_dir)
    return files


def serve(files):
    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            path = self.path.partition("?")[0]
            if path not in files:
                self.send_error(404)
                return
            mime, data = files[path]
            self.send_response(200)
            self.send_header("Content-Type", mime)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def log_message(self, *_):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


def result(raw):
    node = re.search(
        r'<pre [^>]*id="results"[^>]*>(.*?)</pre>', raw.decode(), re.DOTALL
    )
    if not node or not node[1]:
        raise RuntimeError("The Three.js module did not finish")
    parsed = json.loads(html.unescape(node[1]))
    if parsed.get("error") or parsed["errors"] or parsed["revision"] != "180":
        raise RuntimeError(str(parsed)[:2000])
    return parsed


def check_examples(opts, base, run):
    # The upstream demos use RAF, random geometry and elapsed time. Wait five
    # frames, check GL errors and reject blank images instead of diffing times.
    probe = """new Promise((resolve, reject) => {
        let frames = 0;
        function sample() {
            const canvas = [...document.querySelectorAll("canvas")].find(c => c.width === 400);
            const gl = canvas?.getContext("webgl2");
            if (!gl || gl.isContextLost()) return reject(Error("Missing WebGL canvas"));
            const error = gl.getError();
            if (error) return reject(Error("WebGL error " + error));
            if (++frames === 5) resolve(true);
            else requestAnimationFrame(sample);
        }
        requestAnimationFrame(sample);
    })"""
    results = {}
    for name in EXAMPLES:
        if not name.endswith(".html"):
            continue
        for policy in ("lazy", "realtime"):
            output = run(
                opts.moli,
                "fetch",
                "--" + policy,
                "--image",
                "--viewport",
                "400x320",
                "--eval",
                probe,
                "--dump",
                "screenshot",
                base + "examples/" + name,
            )
            path = opts.out / f"{policy}-{Path(name).stem}.png"
            path.write_bytes(output)
            image = Image.open(path).convert("RGB").crop((0, 60, 400, 320))
            spread = max(ImageStat.Stat(image).stddev)
            if spread < 5:
                raise RuntimeError(f"Blank output in {path}")
            results[path.name] = round(spread, 2)
            print(policy, name, "rendered", flush=True)
    return results


def compare(opts, server, profile):
    env = dict(os.environ, MOLI_WEBGL_BACKEND="swiftshader")
    for key in list(env):
        if key.lower() in ("all_proxy", "http_proxy", "https_proxy"):
            del env[key]

    def run(*cmd):
        return subprocess.check_output(cmd, timeout=60, env=env)

    base = f"http://127.0.0.1:{server.server_port}/"
    report = {"animation": {}}
    if opts.official or opts.examples_dir:
        report["examples"] = check_examples(opts, base, run)
    probe = FIXTURE.with_name("webgl-canvases.js")
    report["canvas"] = json.loads(
        run(opts.moli, "fetch", "--lazy", "--eval-file", probe, base + "empty")
    )
    if report["canvas"] != {"passed": True}:
        raise RuntimeError(f"Canvas tests failed: {report['canvas']}")
    for policy in ("lazy", "realtime"):
        animation = json.loads(
            run(
                opts.moli,
                "fetch",
                "--" + policy,
                "--viewport",
                "300x360",
                "--eval",
                "window.done",
                base + "animation",
            )
        )
        if (
            animation["error"]
            or animation["drawCalls"] != 1
            or len(set(map(tuple, animation["colors"]))) != 6
        ):
            raise RuntimeError(f"{policy} animation failed: {animation}")
        report["animation"][policy] = animation
        print(policy, "animation: six distinct frames", flush=True)
    for mode in ("shadow", "cube", "instances", "texture", "target"):
        url = base + "?" + mode
        reference = opts.out / f"chromium-{mode}.png"
        raw = run(
            opts.chromium,
            "--headless",
            "--disable-background-networking",
            "--no-first-run",
            "--use-gl=angle",
            "--use-angle=swiftshader",
            "--enable-unsafe-swiftshader",
            "--window-size=300,360",
            "--hide-scrollbars",
            "--user-data-dir=" + profile,
            "--screenshot=" + str(reference.absolute()),
            "--dump-dom",
            url,
        )
        expected = result(raw)
        reference_image = Image.open(reference).convert("RGB").crop((0, 0, 240, 240))
        report[mode] = {"chromium": expected}
        for policy in ("lazy", "realtime"):
            cmd = [opts.moli, "fetch", "--" + policy, "--viewport", "300x360", "--dump"]
            actual = result(run(*cmd, "html", url))
            path = opts.out / f"{policy}-{mode}.png"
            path.write_bytes(run(*cmd, "screenshot", url))
            image = Image.open(path).convert("RGB").crop((0, 0, 240, 240))
            diff = ImageChops.difference(image, reference_image)
            actual["mean_error"] = sum(ImageStat.Stat(diff).mean) / 3
            if (
                actual["mean_error"] > 3
                or abs(actual["changed"] - expected["changed"]) > 1500
                or max(abs(a - b) for a, b in zip(actual["center"], expected["center"]))
                > 12
            ):
                diff.save(opts.out / f"{policy}-{mode}-diff.png")
                raise RuntimeError(f"{policy} {actual} differs from {expected}")
            report[mode][policy] = actual
            print(
                policy,
                mode,
                actual["changed"],
                "changed pixels, RGB mean absolute error",
                round(actual["mean_error"], 4),
                flush=True,
            )
    (opts.out / "report.json").write_text(json.dumps(report, indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("moli", type=Path)
    parser.add_argument("--out", type=Path, default=Path("target/three"))
    parser.add_argument("--chromium", default="chromium")
    parser.add_argument("--package", type=Path, help="Local three-0.180.0.tgz")
    parser.add_argument(
        "--official",
        action="store_true",
        help="Also run five unmodified Three.js r180 examples",
    )
    parser.add_argument(
        "--examples-dir",
        type=Path,
        help="Local r180 examples directory, implies --official",
    )
    opts = parser.parse_args()
    opts.out.mkdir(exist_ok=True, parents=True)
    with (
        serve(fixtures(opts)) as server,
        tempfile.TemporaryDirectory() as profile,
    ):
        try:
            compare(opts, server, profile)
        finally:
            server.shutdown()


if __name__ == "__main__":
    main()
