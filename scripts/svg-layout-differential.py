#!/usr/bin/env python3
"""Compare SVG geometry, mutations, event targets, and pixels with Chromium.

Run from the repository root with the benchmark CDP client and Pillow.

    uv run --project moli-benchmark --with pillow python scripts/svg-layout-differential.py \
        --chromium /path/to/chrome --moli target/debug/moli --resvg /path/to/resvg
"""

import argparse
import asyncio
import base64
import io
import json
import math
import socket
import subprocess
from dataclasses import dataclass, field
from pathlib import Path
from tempfile import TemporaryDirectory

from PIL import Image

from moli_benchmark.raw_cdp import connect_raw_cdp

WIDTH, HEIGHT = 440, 180
PAGE = '<!doctype html><meta charset="utf-8"><style>body{margin:0}svg{display:block}</style>'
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
    return {
        curve: box(curve), length: curve.getTotalLength(), point: [point.x, point.y],
        matrix: [matrix.a, matrix.b, matrix.c, matrix.d, matrix.e, matrix.f],
        before, hits, after: box(tile), moved: hit(91, 40),
    };
})()"""
REGION = """<svg xmlns="http://www.w3.org/2000/svg" width="160" height="96">
  <filter id="offset" filterUnits="userSpaceOnUse" x="30" y="0" width="90" height="48">
    <feOffset dx="35"/>
  </filter>
  <filter id="alpha" filterUnits="userSpaceOnUse" x="30" y="50" width="90" height="45">
    <feOffset in="SourceAlpha" dx="35" result="shift"/>
    <feFlood flood-color="red" result="red"/>
    <feComposite in="red" in2="shift" operator="in"/>
  </filter>
  <rect x="3" y="10" width="12" height="18" fill="red" filter="url(#offset)"/>
  <rect x="20" y="28" width="20" height="18" fill="red" filter="url(#offset)"/>
  <rect x="3" y="60" width="12" height="18" fill="red" filter="url(#alpha)"/>
</svg>"""
OFFSET_COLOR = """<svg xmlns="http://www.w3.org/2000/svg" width="160" height="96">
  <filter id="still" filterUnits="userSpaceOnUse" x="0" y="0" width="60" height="50">
    <feOffset dx="0"/>
  </filter>
  <filter id="moved" filterUnits="userSpaceOnUse" x="65" y="0" width="90" height="50">
    <feOffset dx="15"/>
  </filter>
  <rect x="10" y="10" width="24" height="22" fill="#060606" filter="url(#still)"/>
  <rect x="80" y="10" width="24" height="22" fill="#060606" filter="url(#moved)"/>
</svg>"""
TEXT = """<svg id="outer" width="200" height="145">
  <text id="letters" x="10 120" y="40" font-size="28" font-family="Arial">AB</text>
  <text id="spans" y="82" font-size="28" font-family="Arial"><tspan id="one" x="10">A</tspan><tspan id="two" x="120" rotate="30">B</tspan></text>
  <text id="blocked" x="10" y="122" font-size="28" font-family="Arial"><tspan pointer-events="none">A</tspan></text>
</svg>"""
SHARED = """<svg width="0" height="0"><defs>
  <linearGradient id="shared"><stop stop-color="red"/><stop offset="1" stop-color="red"/></linearGradient>
</defs></svg>
<svg width="90" height="40" style="position:absolute;left:0;top:10px">
  <rect id="a" width="90" height="30" fill="url(#shared)"/>
</svg>
<svg width="90" height="40" style="position:absolute;left:100px;top:10px">
  <rect id="b" width="90" height="30" fill="url(#shared)"/>
</svg>
<svg width="90" height="40" style="position:absolute;left:200px;top:10px">
  <rect id="c" width="90" height="30" fill="green"/>
</svg>"""
SHARED_MUTATION = """(() => {
    const nodes = ['a', 'b', 'c'].map(id => document.getElementById(id));
    const boxes = () => nodes.map(node => [node.getBoundingClientRect().width, node.getBBox().width]);
    const before = boxes();
    for (const stop of document.querySelectorAll('stop')) stop.setAttribute('stop-color', 'blue');
    return [before, boxes()];
})()"""
RETAINED_DEFINITIONS = """<svg width="0" height="0"><defs id="earlier"></defs></svg>
<svg width="0" height="0"><defs id="definitions"><linearGradient id="gradient">
    <stop stop-color="red"/><stop offset="1" stop-color="red"/>
</linearGradient><rect id="icon" width="32" height="24" fill="red"/></defs></svg>
<svg width="32" height="24" style="position:absolute;left:0;top:0">
    <rect width="32" height="24" fill="url(#gradient) blue"/>
</svg>
<svg width="32" height="24" style="position:absolute;left:36px;top:0">
    <foreignObject width="32" height="24" overflow="hidden">
        <div id="embedded-css" style="width:100%;height:100%;display:flex">
            <svg viewBox="0 0 32 24" preserveAspectRatio="none" style="flex:none;width:100%;height:100%">
                <rect width="32" height="24" fill="url(#gradient) blue"/>
            </svg>
        </div>
    </foreignObject>
</svg>
<svg width="32" height="24" style="position:absolute;left:72px;top:0">
    <rect width="32" height="24" fill="lime"/>
</svg>
<svg width="32" height="24" style="position:absolute;left:108px;top:0">
    <use href="#icon"/>
</svg>
<div id="shadow-host"></div>
<script>
const earlier = document.getElementById('earlier');
const definitions = document.getElementById('definitions');
const gradient = document.getElementById('gradient');
const shadow = document.getElementById('shadow-host').attachShadow({mode:'open'});
shadow.innerHTML = '<svg width="0" height="0"><defs></defs></svg>';
</script>"""
VIEWPORT = """<svg width="50vw" height="50vh" viewBox="0 0 100 50" preserveAspectRatio="none">
    <g transform="translate(7 5) rotate(24)">
      <path id="curve" d="M0 0 Q20 10 40 14" stroke="red"/>
    </g>
</svg>"""
VIEWPORT_GEOMETRY = """(() => {
    const curve = document.getElementById('curve');
    const {x, y, width, height} = curve.getBoundingClientRect();
    const matrix = curve.getScreenCTM();
    const p = curve.getPointAtLength(15);
    return [[x, y, width, height], [matrix.a, matrix.b, matrix.c, matrix.d, matrix.e, matrix.f], [p.x, p.y]];
})()"""
LENGTH_VIEWPORTS = """<div style="width:340px;height:120px">
  <svg id="length-root" width="50%" height="50%" style="width:180px;height:80px">
    <rect id="length-shape" width="50%" height="50%"/>
    <svg id="length-inner" x="25%" width="50%" height="50%">
      <rect id="length-inner-shape" width="50%" height="50%"/>
    </svg>
    <svg id="length-box" x="25%" width="50%" height="50%" viewBox="0 0 160 60">
      <rect id="length-box-shape" width="50%" height="50%"/>
    </svg>
  </svg>
</div>
<svg id="length-page" width="50%" height="10%" viewBox="0 0 10 5">
  <rect id="length-page-shape" width="50%" height="50%"/>
</svg>"""
LENGTH_GEOMETRY = """(() => {
    const ids = ['root', 'shape', 'inner', 'inner-shape', 'box', 'box-shape', 'page', 'page-shape'];
    const elements = ids.map(id => document.getElementById('length-' + id));
    const read = () => elements.map(el => [
        el.width.baseVal.value, el.height.baseVal.value, el.x.baseVal.value,
        el.getBoundingClientRect().width,
    ]);
    const before = read();
    elements[0].style.width = '240px';
    elements[0].style.height = '100px';
    return [before, read()];
})()"""
EMBEDDED_VIEWPORT = """<svg width="200" height="100" viewBox="0 0 100 50">
  <foreignObject x="10" y="5" width="30" height="20">
    <div style="padding-left:3px;padding-top:2px">
      <svg width="20" height="10" viewBox="0 0 10 5">
        <rect id="nested" x="1" y="1" width="2" height="3" fill="red"/>
      </svg>
    </div>
  </foreignObject>
</svg>"""
EMBEDDED_GEOMETRY = """(() => {
    const node = document.querySelector('#nested');
    const matrix = m => m && [m.a, m.b, m.c, m.d, m.e, m.f];
    const screen = matrix(node.getScreenCTM());
    const ctm = matrix(node.getCTM());
    const {x, y, width, height} = node.getBoundingClientRect();
    return {screen, ctm, rect: [x, y, width, height], hit: document.elementFromPoint(32, 24)?.id};
})()"""
EMBEDDED_SCROLL = """<svg width="240" height="160" viewBox="0 0 120 80">
  <foreignObject id="foreign" x="10" y="10" width="100" height="70">
    <div id="scroller" style="width:80px;height:40px;overflow:hidden">
      <div id="first" style="height:20px;background:red"></div>
      <div id="rest" style="height:80px;background:blue;position:relative">
        <div id="end" style="position:absolute;top:66px;width:4px;height:10px"></div>
      </div>
    </div>
  </foreignObject>
</svg>"""
EMBEDDED_SCROLL_METRICS = """(() => {
    const node = id => document.getElementById(id);
    const scroller = node('scroller');
    const dimensions = [scroller.offsetWidth, scroller.clientWidth, scroller.scrollHeight,
        scroller.getBoundingClientRect().width, scroller.offsetParent?.id];
    const hit = () => document.elementFromPoint(30, 30)?.id;
    const before = [node('rest').getBoundingClientRect().y, hit()];
    node('end').scrollIntoView({block:'end'});
    const intoView = scroller.scrollTop;
    scroller.scrollTop = 20;
    return {dimensions, before, intoView, scrolled: scroller.scrollTop,
        after: [node('rest').getBoundingClientRect().y, hit()]};
})()"""
CANVAS = """(async () => {
    const canvas = document.createElement('canvas');
    canvas.width = 400;
    canvas.height = 200;
    const ctx = canvas.getContext('2d');
    async function bitmapSize(image, options) {
        try {
            const bitmap = await createImageBitmap(image, options);
            return [bitmap.width, bitmap.height];
        } catch (error) {
            return error.name;
        }
    }
    const results = [];
    for (const [image, edge] of [[document.images[0], 80], [document.images[1], 200]]) {
        ctx.clearRect(0, 0, canvas.width, canvas.height);
        ctx.drawImage(image, 0, 0);
        results.push({
            natural: [image.naturalWidth, image.naturalHeight],
            edge: [...ctx.getImageData(edge - 1, 20, 2, 1).data],
            bitmap: await bitmapSize(image),
            oneAxis: await bitmapSize(image, {resizeWidth: 60}),
            twoAxes: await bitmapSize(image, {resizeWidth: 80, resizeHeight: 40}),
        });
    }
    for (const image of [...document.images].slice(2)) {
        results.push(await bitmapSize(image, {resizeWidth: 20, resizeHeight: 30}));
    }
    return results;
})()"""


@dataclass(frozen=True)
class Case:
    name: str
    markup: str
    expression: str = "null"
    points: dict = field(default_factory=dict)
    spec_pixels: dict = field(default_factory=dict)
    resvg_markup: str | None = None
    numeric_tolerance: float = 1e-4

    def page_url(self):
        return "data:text/html;base64," + base64.b64encode((PAGE + self.markup).encode()).decode()

    def evaluate(self):
        return f"Promise.resolve(({self.expression})).then(value => JSON.stringify([[innerWidth, innerHeight], value]))"


def hits(points):
    return json.dumps(points) + ".map(([x,y])=>document.elementFromPoint(x,y)?.id)"


def svg_canvas_images():
    images = []
    for size in ['width="80" height="80"', '', 'width="0"', 'height="0"']:
        svg = (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10" {size}>'
               '<rect width="10" height="10" fill="red"/></svg>')
        encoded = base64.b64encode(svg.encode()).decode()
        images.append(f'<img srcset="data:image/svg+xml;base64,{encoded} 2x">')
    return "".join(images)


def cases():
    buffer = io.BytesIO()
    Image.new("RGB", (3, 3), (230, 40, 20)).save(buffer, format="PNG")
    url = "data:image/png;base64," + base64.b64encode(buffer.getvalue()).decode()
    images = []
    for x, name, attrs in [
        (0, "stroke", 'pointer-events="stroke"'),
        (45, "fill-none", 'fill="none"'),
        (90, "hidden-all", 'visibility="hidden" pointer-events="all"'),
        (135, "hidden-visible", 'visibility="hidden" pointer-events="visibleStroke"'),
        (180, "pointer-none", 'pointer-events="none"'),
        (225, "transparent", 'opacity="0" pointer-events="painted"'),
    ]:
        images.append(f'<image id="{name}" x="{x}" width="40" height="40" href="{url}" {attrs}/>')
    return [
        Case("paths, transforms and use mutation", SVG, GEOMETRY, {
            "gradient start": (12, 20), "gradient middle": (44, 24), "outside clip": (80, 20),
            "moved instance": (92, 40), "outside path fill": (122, 66), "path stroke": (28, 76),
        }, resvg_markup=SVG.replace('id="tile" href="#icon" x="50"', 'id="tile" href="#icon" x="43"')),
        Case("image pointer events", '<svg id="outer" width="270" height="50">' + "".join(images) + '</svg>',
             hits([[20, 20], [65, 20], [110, 20], [155, 20], [200, 20], [245, 20]])),
        Case("positioned and rotated text cells", TEXT, hits([
             [14, 30], [80, 30], [128, 30], [14, 73], [80, 74], [124, 74], [138, 85], [14, 113],
        ])),
        Case("filter region input clip", REGION, points={
            "outside source": (42, 19), "outside alpha": (42, 69),
            "outside part": (58, 34), "inside part": (70, 34),
        }, spec_pixels={"outside source": (255, 255, 255), "outside alpha": (255, 255, 255),
                        "outside part": (255, 255, 255)}),
        Case("dark offset colors", OFFSET_COLOR, points={"no offset": (15, 20), "offset": (103, 20)},
             resvg_markup=OFFSET_COLOR),
        Case("shared definition mutation", SHARED, SHARED_MUTATION,
             {"first consumer": (35, 18), "second consumer": (135, 18), "independent scene": (235, 18)}),
        Case("CSS viewport units and rotated curve", VIEWPORT, VIEWPORT_GEOMETRY, numeric_tolerance=0.1),
        Case("SVG attribute lengths and used viewports", LENGTH_VIEWPORTS, LENGTH_GEOMETRY),
        Case("SVG viewport inside foreignObject", EMBEDDED_VIEWPORT, EMBEDDED_GEOMETRY,
             {"rect": (32, 24), "outside rect": (40, 24)}),
        Case("foreignObject CSSOM and programmatic scroll", EMBEDDED_SCROLL, EMBEDDED_SCROLL_METRICS,
             {"inside scrolled content": (30, 30), "outside scroll clip": (30, 108)}),
        Case("SVG canvas size and ImageBitmap resizing", svg_canvas_images(), CANVAS),
    ]


def run(command):
    process = subprocess.run(command, capture_output=True, timeout=40)
    if process.returncode:
        raise RuntimeError(f"{command[0]} exited {process.returncode}: {process.stderr.decode(errors='replace')}")
    return process.stdout


async def command(client, method, params=None, session=None):
    message_id = await client.send(method, params, session_id=session)
    response, events = await client.recv_until_id(message_id, method=method)
    return response.get("result", {}), events


async def load(client, session, url):
    result, events = await command(client, "Page.navigate", {"url": url}, session)
    if "errorText" in result:
        raise RuntimeError(result["errorText"])
    def loaded(event):
        return event.get("sessionId") == session and event.get("method") == "Page.loadEventFired"

    if any(loaded(event) for event in events):
        return
    deadline = asyncio.get_running_loop().time() + 10
    while not loaded(await asyncio.wait_for(client.recv(), deadline - asyncio.get_running_loop().time())):
        pass


def compare(actual, expected, tolerance, label):
    if type(actual) in (int, float) and type(expected) in (int, float):
        if math.isclose(actual, expected, rel_tol=1e-7, abs_tol=tolerance):
            return
    elif isinstance(actual, list) and isinstance(expected, list) and len(actual) == len(expected):
        for index, (a, b) in enumerate(zip(actual, expected)):
            compare(a, b, tolerance, f"{label}[{index}]")
        return
    elif isinstance(actual, dict) and isinstance(expected, dict) and actual.keys() == expected.keys():
        for key in actual:
            compare(actual[key], expected[key], tolerance, f"{label}.{key}")
        return
    elif actual == expected:
        return
    raise AssertionError(f"{label}: Moli {actual}, reference {expected}")


def pixels(data, points):
    with Image.open(io.BytesIO(data)) as image:
        if image.size not in {(WIDTH, HEIGHT), (160, 96)}:
            raise AssertionError(f"unexpected screenshot size {image.size}")
        background = Image.new("RGBA", image.size, "white")
        image = Image.alpha_composite(background, image.convert("RGBA")).convert("RGB")
        return {name: list(image.getpixel(point)) for name, point in points.items()}


async def check(case, args, client, session, directory):
    url = case.page_url()
    fetch = [args.moli, "fetch", "--realtime", "--image", "--font", "--wait", "load",
             "--viewport", f"{WIDTH}x{HEIGHT}", "--eval", case.evaluate(), url]
    expected, _ = await command(client, "Runtime.evaluate", {
        "expression": case.evaluate(), "returnByValue": True, "awaitPromise": True,
    }, session)
    if "exceptionDetails" in expected:
        raise RuntimeError(f"Chromium evaluation failed in {case.name}: {expected['exceptionDetails']}")
    actual = json.loads(run(fetch))
    chrome = json.loads(expected["result"]["value"])
    if actual[0] != [WIDTH, HEIGHT] or chrome[0] != [WIDTH, HEIGHT]:
        raise AssertionError(f"viewport: Moli {actual[0]}, Chromium {chrome[0]}")
    compare(actual[1], chrome[1], case.numeric_tolerance, case.name)
    if not case.points:
        print(f"PASS {case.name}")
        return

    screenshot, _ = await command(client, "Page.captureScreenshot", {"format": "png"}, session)
    chrome_pixels = pixels(base64.b64decode(screenshot["data"]), case.points)
    moli_pixels = pixels(run(fetch + ["--dump", "screenshot"]), case.points)
    for name in case.points:
        spec = case.spec_pixels.get(name)
        if spec is not None:
            compare(moli_pixels[name], list(spec), 0, f"{case.name}: {name} (Filter Effects §9.4)")
            if chrome_pixels[name] != list(spec):
                print(f"  Chromium divergence for {name}: {chrome_pixels[name]} (spec {list(spec)})")
        else:
            compare(moli_pixels[name], chrome_pixels[name], 3, f"{case.name}: {name}")

    if args.resvg and case.resvg_markup:
        source = directory / "fixture.svg"
        output = directory / "resvg.png"
        source.write_text(case.resvg_markup, encoding="utf-8")
        run([args.resvg, source, output])
        compare(moli_pixels, pixels(output.read_bytes(), case.points), 3, f"{case.name} (resvg)")
    print(f"PASS {case.name} ({len(case.points)} pixel samples)")


async def target_session(client):
    target, _ = await command(client, "Target.createTarget", {"url": "about:blank"})
    attached, _ = await command(client, "Target.attachToTarget", {
        "targetId": target["targetId"], "flatten": True,
    })
    session = attached["sessionId"]
    await command(client, "Page.enable", session=session)
    await command(client, "Emulation.setDeviceMetricsOverride", {
        "width": WIDTH, "height": HEIGHT, "deviceScaleFactor": 1, "mobile": False,
    }, session)
    return session


async def retained_definition_pixels(client, session):
    await load(client, session, Case("", RETAINED_DEFINITIONS).page_url())
    _, events = await command(client, "Page.startScreencast", {"format": "png"}, session)
    def is_frame(event):
        return event.get("method") == "Page.screencastFrame" and event.get("sessionId") == session

    frame = next((event for event in events if is_frame(event)), None)
    deadline = asyncio.get_running_loop().time() + 10
    while frame is None:
        event = await asyncio.wait_for(client.recv(), deadline - asyncio.get_running_loop().time())
        if is_frame(event):
            frame = event
    points = {"direct": (8, 8), "embedded": (44, 8), "embedded edge": (60, 8),
              "independent": (80, 8), "use instance": (116, 8)}
    params = frame["params"]
    result = {"first frame": pixels(base64.b64decode(params["data"]), points)}
    await command(client, "Page.screencastFrameAck", {"sessionId": params["sessionId"]}, session)
    for label, script in [
        ("earlier duplicate ID", """earlier.innerHTML = '<linearGradient id="gradient"><stop stop-color="blue"/></linearGradient><rect id="icon" width="32" height="24" fill="blue"/>'"""),
        ("duplicate removed", "earlier.textContent = ''"),
        ("definition removed", "gradient.remove()"),
        ("definition restored", "definitions.append(gradient)"),
        ("definition moved out of scope", "shadow.querySelector('defs').append(gradient)"),
        ("embedded CSS resized", "definitions.append(gradient); document.getElementById('embedded-css').style.width = '16px'"),
    ]:
        evaluation, _ = await command(client, "Runtime.evaluate", {"expression": script}, session)
        if "exceptionDetails" in evaluation:
            raise RuntimeError(f"Retained SVG mutation failed for {label}: {evaluation['exceptionDetails']}")
        frame, _ = await command(client, "Page.captureScreenshot", {"format": "png"}, session)
        result[label] = pixels(base64.b64decode(frame["data"]), points)
    await command(client, "Page.stopScreencast", session=session)
    return result


async def check_retained_definitions(args, chromium, session, directory):
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    with (directory / "moli.log").open("w+") as log:
        process = subprocess.Popen([
            args.moli, "serve", "--realtime", "--screencast-interval-ms", "50",
            "--port", str(port), "--profile-dir", directory / "moli",
        ], stdout=log, stderr=subprocess.STDOUT)
        client = None
        try:
            deadline = asyncio.get_running_loop().time() + 15
            while client is None:
                try:
                    client = await connect_raw_cdp(f"http://127.0.0.1:{port}")
                except OSError:
                    if process.poll() is not None or asyncio.get_running_loop().time() >= deadline:
                        log.seek(0)
                        raise RuntimeError(f"Moli CDP failed to start: {log.read()}") from None
                    await asyncio.sleep(0.05)
            moli_session = await target_session(client)
            actual, expected = await asyncio.gather(
                retained_definition_pixels(client, moli_session),
                retained_definition_pixels(chromium, session),
            )
            compare(actual, expected, 3, "retained SVG definitions")
            print("PASS retained SVG definitions and embedded CSS (7 frames, 5 pixel samples each)")
        finally:
            if client:
                await client.websocket.close()
            stop_browser(process)


def stop_browser(process):
    if process.poll() is not None:
        return
    process.terminate()
    try:
        process.wait(timeout=3)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait(timeout=3)


async def run_suite(args, directory):
    profile = directory / "chrome"
    process = subprocess.Popen([
        args.chromium, "--headless", "--disable-gpu", "--no-first-run",
        "--disable-background-networking", "--hide-scrollbars",
        "--remote-debugging-address=127.0.0.1", "--remote-debugging-port=0",
        f"--user-data-dir={profile}", "about:blank",
    ], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    client = None
    try:
        active_port = profile / "DevToolsActivePort"
        deadline = asyncio.get_running_loop().time() + 10
        while not active_port.exists():
            if process.poll() is not None or asyncio.get_running_loop().time() >= deadline:
                raise RuntimeError("Chromium CDP failed to start")
            await asyncio.sleep(0.05)
        port = int(active_port.read_text().splitlines()[0])
        client = await connect_raw_cdp(f"http://127.0.0.1:{port}")
        session = await target_session(client)
        for case in cases():
            await load(client, session, case.page_url())
            await check(case, args, client, session, directory)
        await check_retained_definitions(args, client, session, directory)
    finally:
        if client:
            await client.websocket.close()
        stop_browser(process)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--moli", type=Path, default=Path("target/debug/moli"))
    parser.add_argument("--chromium", type=Path, required=True)
    parser.add_argument("--resvg", type=Path)
    args = parser.parse_args()
    with TemporaryDirectory(prefix="moli-svg-oracles-", ignore_cleanup_errors=True) as directory:
        asyncio.run(run_suite(args, Path(directory)))


if __name__ == "__main__":
    main()
