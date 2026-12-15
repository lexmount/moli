"""One page that issues every request class once, and the clients that load it.

Origin A (https://localhost:A) serves the page; origin B (https://localhost:B)
is cross-origin (same site) for CORS requests. Each request class has its own
path, so captures from different clients line up by (method, path).
"""

from __future__ import annotations

import os
import shutil
import signal
import subprocess
import tempfile
import time
from pathlib import Path

PAGE = """<!doctype html><html><head><meta charset=utf-8><title>wire</title>
<link rel=stylesheet href=/style.css>
<script src=/script.js></script>
</head><body><p class=f>font probe</p>
<img src=/img.png>
<video src=/video.mp4 preload=auto muted></video>
<iframe src=/frame.html></iframe>
<iframe src=/frame-redirect></iframe>
<form id=form method=post action=/form><input name=a value=1></form>
<script>
const B = "https://localhost:%(b)d";
const step = fn => Promise.race([Promise.resolve().then(fn).catch(() => {}),
  new Promise(r => setTimeout(r, 3000))]);
const run = async () => {
  await step(() => fetch('/fetch-get', {headers: {'X-Custom': 'a'}}));
  await step(() => fetch('/fetch-post', {method: 'POST',
    headers: {'Content-Type': 'application/json', 'X-Custom': 'a'}, body: '{"a":1}'}));
  await step(() => fetch(B + '/cors-simple'));
  await step(() => fetch(B + '/cors-get', {headers: {'X-Custom': 'a'}}));
  await step(() => fetch(B + '/cors-post', {method: 'POST', credentials: 'include',
    headers: {'Content-Type': 'application/json'}, body: '{"a":1}'}));
  await step(() => new Promise(r => { const x = new XMLHttpRequest();
    x.open('GET', '/xhr'); x.onloadend = r; x.send(); }));
  await step(() => fetch('/omit', {credentials: 'omit'}));
  await step(() => fetch('/redir'));
  await step(() => new Promise(r => { const e = new EventSource('/sse');
    e.onmessage = e.onerror = () => { e.close(); r(); }; }));
  await step(() => new Promise(r => { const w = new WebSocket('wss://' + location.host + '/ws');
    w.onmessage = () => w.close(); w.onclose = w.onerror = r; }));
  document.getElementById('form').submit();
};
if (document.readyState === 'complete') run(); else addEventListener('load', run);
</script></body></html>"""

LANDING = b"<!doctype html><title>landing</title><script>window.__done = true</script>done"
PNG = bytes.fromhex(
    "89504e470d0a1a0a0000000d4948445200000001000000010806000000"
    "1f15c4890000000d49444154789c6360000002000154a24f5d0000000049454e44ae426082")
STYLE = b"@font-face{font-family:F;src:url(/font.woff2) format('woff2')}.f{font-family:F}"


def router(port_b: int):
    def route(request: dict):
        method, path = request["method"], request["path"].split("?")[0]
        fields = {k.lower(): v for k, v in request["headers"]}
        base = [("cache-control", "no-store")]
        cors = [("access-control-allow-origin", fields.get("origin", "*")),
                ("access-control-allow-credentials", "true")]
        if method == "OPTIONS":
            return 204, base + cors + [
                ("access-control-allow-headers", "x-custom, content-type"),
                ("access-control-allow-methods", "GET, POST")], b""
        if path.startswith("/cors-"):
            return 200, base + cors + [("content-type", "text/plain")], b"ok"
        table = {
            "/": (200, [("content-type", "text/html"),
                        ("set-cookie", "cap=1; Path=/; Secure; SameSite=None")],
                  (PAGE % {"b": port_b}).encode()),
            "/style.css": (200, [("content-type", "text/css")], STYLE),
            "/script.js": (200, [("content-type", "text/javascript")], b"void 0;"),
            "/img.png": (200, [("content-type", "image/png")], PNG),
            "/font.woff2": (200, [("content-type", "font/woff2")], b"wOF2"),
            "/video.mp4": (206, [("content-type", "video/mp4"),
                                 ("content-range", "bytes 0-7/8")], b"\0\0\0\x08ftyp"[:8]),
            "/frame.html": (200, [("content-type", "text/html")], b"<!doctype html>frame"),
            "/frame-redirect": (302, [("location", "/frame-final")], b""),
            "/frame-final": (200, [("content-type", "text/html")], b"<!doctype html>final"),
            "/redir": (302, [("location", "/redir-final")], b""),
            "/sse": (200, [("content-type", "text/event-stream")], b"retry: 60000\ndata: hi\n\n"),
            "/form": (303, [("location", "/landing")], b""),
            "/landing": (200, [("content-type", "text/html")], LANDING),
        }
        status, headers, body = table.get(path, (200 if path in (
            "/fetch-get", "/fetch-post", "/xhr", "/omit", "/redir-final") else 404,
            [("content-type", "text/plain")], b"ok"))
        return status, base + headers, body
    return route


def _wait_for(log: Path, needle: str, deadline: float) -> bool:
    while time.monotonic() < deadline:
        if log.exists() and needle in log.read_text():
            return True
        time.sleep(0.2)
    return False


def _kill(proc: subprocess.Popen) -> None:
    if proc.poll() is None:
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
    proc.wait(timeout=10)


def run_chromium(chrome: str, url: str, log: Path, proxy: str | None = None,
                 extra: list[str] = (), timeout_s: float = 45) -> dict:
    """Real Chromium, launched with the URL (no CDP, no automation headers)."""
    with tempfile.TemporaryDirectory(prefix="wire-chrome-") as profile:
        # Headful under Xvfb by default: headless Chromium adds Accept-Language
        # in a different slot (measured, Chrome for Testing 156 on Linux).
        headless = os.environ.get("WIRE_CHROMIUM_HEADLESS") == "1"
        display = ["xvfb-run", "-a"] if shutil.which("xvfb-run") and not headless else []
        mode = [] if display else ["--headless=new"]
        args = [*display, chrome, *mode, "--no-sandbox", "--ignore-certificate-errors",
                f"--user-data-dir={profile}", "--no-first-run",
                "--no-default-browser-check", "--disable-background-networking",
                # Nothing but loopback resolves: no public traffic from Chromium. The
                # rules also match IP literals, so the loopback proxy is excluded.
                "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE localhost, EXCLUDE 127.0.0.1"]
        if proxy:
            args += [f"--proxy-server={proxy}", "--proxy-bypass-list=<-loopback>"]
        args += list(extra)
        # The locale comes from the environment (--lang also moves the slot).
        env = {**os.environ, "LANG": "en_US.UTF-8", "LANGUAGE": "en_US"}
        proc = subprocess.Popen(args + [url], stdout=subprocess.DEVNULL, env=env,
                                stderr=subprocess.PIPE, start_new_session=True)
        try:
            done = _wait_for(log, '"/landing"', time.monotonic() + timeout_s)
            time.sleep(1.5)
        finally:
            _kill(proc)
        return {"client": "chromium", "landed": done,
                "stderr_tail": proc.stderr.read().decode(errors="replace")[-800:]}


def run_moli(moli: str, url: str, ca: Path, profile: str, proxy: str | None = None,
             timeout_s: float = 60) -> dict:
    args = [moli, "fetch", url, "--ca-cert", str(ca), "--net-profile", profile,
            "--accept-lang", "en-US", "--resource", "--wait-script", "window.__done === true",
            "--timeout-ms", "30000"]
    if proxy:
        args += ["--http-proxy", proxy]
    proc = subprocess.Popen(args, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
                            start_new_session=True)
    try:
        _, err = proc.communicate(timeout=timeout_s)
    except subprocess.TimeoutExpired:
        _kill(proc)
        err = b"timeout"
    return {"client": f"moli-{profile}", "exit": proc.returncode,
            "stderr_tail": err.decode(errors="replace")[-800:]}
