"""Linux release smoke for profile-owned scratch files, including unlinked files."""
from __future__ import annotations

import asyncio
import json
import os
import re
import sqlite3
import subprocess
import tempfile
import threading
from collections import Counter
from contextlib import closing
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from playwright.async_api import async_playwright

from .config import REPO_ROOT, clear_current_process_proxy_env, moli_binary
from .diagnostics import new_cdp_session
from .serve import start_moli_serve, stop_browser, wait_for_browser_endpoint

SIZE = 4 * 1024 * 1024
READ_BODY = """async () => {
    sessionStorage.setItem('test', 'scratch');
    localStorage.setItem('test', 'durable');
    const fetchData = await (await fetch('/body?fetch')).arrayBuffer();
    const xhrData = await new Promise((resolve, reject) => {
        const xhr = new XMLHttpRequest();
        xhr.open('GET', '/body?xhr');
        xhr.responseType = 'arraybuffer';
        xhr.onload = () => resolve(xhr.response);
        xhr.onerror = reject;
        xhr.send();
    });
    const worker = new Worker('/worker.js');
    const workerData = await new Promise((resolve, reject) => {
        worker.onmessage = event => resolve(event.data);
        worker.onerror = reject;
    });
    worker.terminate();
    return [fetchData, xhrData, workerData].map(buffer => {
        const data = new Uint8Array(buffer);
        return [data.length, data[0], data.at(-1)];
    });
}"""
EXPECTED = [[SIZE, 97, 97]] * 3


def trace(root: Path, label: str) -> tuple[str, ...]:
    # Separate logs per thread keep syscall arguments and results on one line.
    return ("strace", "-ff", "-qq", "-y", "-s", "512", "-e", "trace=%file,pwrite64",
            "-o", str(root / label))


def check_trace(root: Path, label: str, profile: Path, expected_pools: int, bodies: int) -> None:
    # Successful writable opens include the kernel-resolved fd path even for
    # relative paths, O_TMPFILE and files immediately unlinked by tempfile.
    writes: Counter[str] = Counter()
    opened_profile = False
    for log in root.glob(f"{label}.*"):
        for line in log.read_text().splitlines():
            if str(root / "system-tmp") in line:
                raise AssertionError(f"{label} used the system temp directory: {line}")
            if line.startswith("pwrite64("):
                write = re.match(r"pwrite64\(\d+<(.+?)>.*\s= (\d+)$", line)
                if write and "(deleted)" in line:
                    path = Path(write[1])
                    if path.parent.name.startswith("moli-storage-") and path.parent.parent == profile:
                        writes[path.parent.name] += int(write[2])
            elif re.match(r"open\w*\(.*\bO_(RDWR|WRONLY|CREAT|TRUNC|TMPFILE)\b|creat\(", line):
                opened = re.search(r" = \d+<([^>]+)>", line)
                if not opened:
                    continue
                if not Path(opened[1]).is_relative_to(profile):
                    raise AssertionError(f"{label} opened a file outside the profile: {line}")
                opened_profile = True
            elif line.startswith(("mkdir", "rename", "link", "symlink")) and line.endswith("= 0"):
                for path in re.findall(r'"(/[^"]*)"', line):
                    if not Path(path).is_relative_to(profile):
                        raise AssertionError(f"{label} changed a path outside the profile: {line}")
    if not opened_profile:
        raise AssertionError(f"{label} trace has no writable profile files")
    if len(writes) != expected_pools or any(size < bodies * SIZE for size in writes.values()):
        raise AssertionError(f"{label} expected {expected_pools} pools with {bodies} bodies each: {writes}")
    if list(profile.glob("moli-storage-*")) or list(profile.glob("moli-import-*")):
        raise AssertionError(f"{label} leaked partition scratch after shutdown")
    print(f"{label}: {len(writes)} profile pools, {sum(writes.values())} response bytes, no external writes")


async def exercise(root: Path, url: str) -> None:
    temp = root / "system-tmp"
    temp.mkdir()
    env = {name: str(temp) for name in ("TMPDIR", "TMP", "TEMP", "SQLITE_TMPDIR")}
    profile = root / "fetch-profile"
    fetch = subprocess.run(
        [*trace(root, "fetch"), moli_binary(), "fetch", url, "--profile-dir",
         profile.relative_to(REPO_ROOT), "--eval", f"({READ_BODY})()"],
        cwd=REPO_ROOT, env=os.environ | env, check=True,
        stdout=subprocess.PIPE, text=True, timeout=30,
    )
    if json.loads(fetch.stdout) != EXPECTED:
        raise AssertionError(fetch.stdout)
    check_trace(root, "fetch", profile, 1, 3)

    profile = root / "serve-profile"
    server = await start_moli_serve(
        extra_args=("--profile-dir", str(profile)), env_overrides=env,
        command_prefix=trace(root, "serve"),
    )
    try:
        endpoint = await wait_for_browser_endpoint(server)
        async with async_playwright() as pw:
            browser = await pw.chromium.connect_over_cdp(endpoint)
            for context in (browser.contexts[0], await browser.new_context()):
                page = await context.new_page()
                await page.goto(url)
                if await page.evaluate(READ_BODY) != EXPECTED:
                    raise AssertionError("incorrect response body")
                cdp = await new_cdp_session(context, page)
                frame = (await cdp.send("Page.getFrameTree"))["frameTree"]["frame"]
                result = await cdp.send("Network.loadNetworkResource", {
                    "frameId": frame["id"], "url": url + "body?cdp",
                    "options": {"disableCache": True, "includeCredentials": False},
                })
                await cdp.send("IO.close", {"handle": result["resource"]["stream"]})
            session = await browser.new_browser_cdp_session()
            await session.send("Browser.close")
            if await asyncio.wait_for(server.process.wait(), 10) != 0:
                raise AssertionError(server.logs[-10:])
    finally:
        await stop_browser(server)
    check_trace(root, "serve", profile, 2, 4)

    profile = root / "import-profile"
    source = root / "firefox"
    db = source / "storage/default/https+++example.com/ls/data.sqlite"
    db.parent.mkdir(parents=True)
    with closing(sqlite3.connect(db)) as connection:
        connection.executescript("""
            CREATE TABLE database (origin TEXT);
            INSERT INTO database VALUES ('https://example.com');
            CREATE TABLE data (key TEXT, conversion_type INTEGER, compression_type INTEGER, value BLOB);
            INSERT INTO data VALUES ('test', 1, 0, X'6162');
        """)
    subprocess.run([*trace(root, "import"), moli_binary(), "import", "--profile-dir", profile,
                    "--firefox-profile-dir", source, "--includes", "storage"],
                   env=os.environ | env, check=True, timeout=30)
    if not (profile / "partitions/default/localstorage.sqlite").is_file():
        raise AssertionError("missing imported localStorage database")
    check_trace(root, "import", profile, 0, 0)


def main() -> None:
    clear_current_process_proxy_env()
    with tempfile.TemporaryDirectory(dir=REPO_ROOT) as work:
        root = Path(work)
        site = root / "site"
        site.mkdir()
        (site / "index.html").write_text("<!doctype html><title>Storage</title>")
        (site / "body").write_bytes(b"a" * SIZE)
        (site / "worker.js").write_text(
            "fetch('/body?worker').then(r => r.arrayBuffer()).then(b => postMessage(b));"
        )
        handler = partial(SimpleHTTPRequestHandler, directory=site)
        with ThreadingHTTPServer(("127.0.0.1", 0), handler) as http:
            threading.Thread(target=http.serve_forever, daemon=True).start()
            try:
                asyncio.run(exercise(root, f"http://127.0.0.1:{http.server_port}/"))
            finally:
                http.shutdown()


if __name__ == "__main__":
    main()
