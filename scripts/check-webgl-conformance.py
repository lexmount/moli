#!/usr/bin/env python3
"""Run unmodified Khronos WebGL pages against a native Moli build.

By default run the regression groups below. Supply --case one or more times
with a path relative to sdk/tests (HTML page or directory). Use --case .
to expand the upstream test lists. This is a developer check, not certification.
"""

import argparse
import concurrent.futures
import functools
import hashlib
import http.server
import json
import os
import shutil
import subprocess
import tempfile
import threading
import urllib.request
import zipfile
from pathlib import Path

REV = "39443210f7f81db4773eb104facadfb85d05dfa4"
DIGEST = "0c02f7cbfd2ebe4354445842689fa36018f9ffaa3472bddd55bd364169a4e1b9"
GROUPS = (
    "conformance/programs",
    "conformance/state",
    "conformance/uniforms",
    "conformance/context/context-lost.html",
    "conformance/context/context-lost-restored.html",
    "conformance/offscreencanvas/context-lost.html",
    "conformance/offscreencanvas/context-lost-restored.html",
    "conformance/offscreencanvas/context-lost-worker.html",
    "conformance/offscreencanvas/context-lost-restored-worker.html",
    "conformance/context/deleted-object-behavior.html",
    "conformance/context/incorrect-context-object-behaviour.html",
    "conformance/context/user-defined-properties-on-context.html",
    "conformance/context/context-no-alpha-fbo-with-alpha.html",
    "conformance/context/zero-sized-canvas.html",
    "conformance/context/context-size-change.html",
    "conformance/textures/image_data",
    "conformance/textures/image",
    "conformance/textures/canvas",
    "conformance/textures/canvas_sub_rectangle",
    "conformance/textures/webgl_canvas",
    "conformance/buffers",
    "conformance2/context",
    "conformance2/programs",
    "conformance2/state",
    "conformance2/query",
    "conformance2/vertex_arrays",
    "conformance2/uniforms",
    "conformance2/buffers",
    "conformance2/textures/image_data",
)
# These pages are marked --max-version 1.9.9 in the upstream list.
WEBGL1_ONLY = (
    "conformance/extensions/oes-vertex-array-object.html",
    "conformance/extensions/oes-vertex-array-object-bufferData.html",
)
# js-test-pre.js reports to window.parent.webglTestHarness. Install it
# before any page scripts run, without changing tests or replacing GL calls.
HARNESS = """
window.webglTestHarness = {
    passed: 0, skipped: 0, failures: [], done: false,
    reportResults(path, ok, message, skipped) {
        if (skipped) this.skipped++;
        else if (ok) this.passed++;
        else this.failures.push(String(message));
    },
    notifyFinished() { this.done = true; }
};
addEventListener('error', e => {
    window.webglTestHarness.failures.push(e.message || "script error");
    window.webglTestHarness.done = true;
});
"""


def upstream(tmp):
    archive = Path(tmp) / "webgl.zip"
    url = f"https://codeload.github.com/KhronosGroup/WebGL/zip/{REV}"
    with urllib.request.urlopen(url, timeout=120) as src, archive.open("wb") as dst:
        shutil.copyfileobj(src, dst)
    if hashlib.sha256(archive.read_bytes()).hexdigest() != DIGEST:
        raise SystemExit("Unexpected Khronos archive checksum")
    prefix = f"WebGL-{REV}/sdk/tests/"
    with zipfile.ZipFile(archive) as files:
        files.extractall(tmp, [p for p in files.namelist() if p.startswith(prefix)])
    return Path(tmp) / prefix


def cases(path, version):
    if path.is_dir():
        path /= "00_test_list.txt"
    if path.suffix != ".txt":
        if not path.is_file():
            raise FileNotFoundError(path)
        yield path
        return
    for line in path.read_text().splitlines():
        parts = line.split("#")[0].split("//")[0].split()
        if not parts:
            continue
        if (
            "--min-version" in parts
            and int(parts[parts.index("--min-version") + 1][0]) > version
        ):
            continue
        if (
            "--max-version" in parts
            and int(parts[parts.index("--max-version") + 1][0]) < version
        ):
            continue
        yield from cases(path.parent / parts[-1], version)


class Handler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *_):
        pass


def run(opts, port, test):
    version, path = test
    url = f"http://127.0.0.1:{port}/{path}?webglVersion={version}&quiet=1"
    command = [
        opts.moli,
        "fetch",
        "--lazy",
        "--image",
        "--timeout-ms",
        str(opts.timeout * 1000),
        "--document-start-script",
        HARNESS,
        "--wait-script",
        "window.webglTestHarness.done",
        "--eval",
        "window.webglTestHarness",
        url,
    ]
    env = {
        k: v
        for k, v in os.environ.items()
        if k.lower() not in ("all_proxy", "http_proxy", "https_proxy")
    }
    env.setdefault("MOLI_WEBGL_BACKEND", "swiftshader")
    try:
        p = subprocess.run(
            command, check=False, env=env, capture_output=True, timeout=opts.timeout + 5
        )
        if p.returncode:
            raise RuntimeError(
                f"exit {p.returncode}: {p.stderr.decode(errors='replace')[-500:]}"
            )
        result = json.loads(p.stdout)
        if not result["done"] or result["passed"] == 0:
            result["failures"].append("No completed assertions")
        return result
    except (RuntimeError, ValueError, subprocess.TimeoutExpired) as error:
        return {"failures": [str(error)], "passed": 0, "skipped": 0, "done": False}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("moli", type=Path)
    parser.add_argument("--suite", type=Path, help="Local Khronos sdk/tests directory")
    parser.add_argument("--case", action="append")
    parser.add_argument("--version", type=int, choices=[1, 2])
    parser.add_argument(
        "--report", type=Path, default=Path("target/webgl-conformance.json")
    )
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--timeout", type=int, default=90)
    opts = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        root = (opts.suite or upstream(tmp)).resolve()
        tests = {}
        for case in opts.case or GROUPS + WEBGL1_ONLY:
            for version in [opts.version] if opts.version else [1, 2]:
                if version == 1 and case.startswith("conformance2/"):
                    continue
                if version == 2 and case in WEBGL1_ONLY:
                    continue
                for path in cases(root / case, version):
                    tests[version, path.resolve().relative_to(root).as_posix()] = None
        if not tests:
            parser.error("No tests selected")
        handler = functools.partial(Handler, directory=root)
        report = {}
        with http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
            threading.Thread(target=server.serve_forever, daemon=True).start()
            check = functools.partial(run, opts, server.server_port)
            with concurrent.futures.ThreadPoolExecutor(opts.jobs) as pool:
                for (version, path), result in zip(tests, pool.map(check, tests)):
                    name = f"WebGL{version}/{path}"
                    report[name] = result
                    errors = result["failures"]
                    print(
                        f"{'FAIL' if errors else 'PASS'} {name} ({result['passed']})",
                        *errors[:1],
                        flush=True,
                    )
            server.shutdown()
    opts.report.parent.mkdir(parents=True, exist_ok=True)
    opts.report.write_text(json.dumps(report, indent=2) + "\n")
    passed = sum(not r["failures"] for r in report.values())
    skipped = sum(r["skipped"] for r in report.values())
    print(f"{passed}/{len(report)} pages passed, {skipped} skipped assertions")
    return int(passed != len(report))


if __name__ == "__main__":
    raise SystemExit(main())
