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

from playwright.async_api import Playwright, async_playwright

from .config import REPO_ROOT, clear_current_process_proxy_env, moli_binary
from .diagnostics import new_cdp_session
from .serve import BrowserProcess, start_moli_serve, stop_browser, wait_for_browser_endpoint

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
        worker.onmessage = ({ data }) => data.error ? reject(new Error(data.error)) : resolve(data);
        worker.onerror = worker.onmessageerror = reject;
    }).finally(() => worker.terminate());
    return [fetchData, xhrData, workerData].map(buffer => {
        const data = new Uint8Array(buffer);
        return [data.length, data[0], data.at(-1)];
    });
}"""
EXPECTED = [[SIZE, 97, 97]] * 3
WORKER = """
fetch('/body?worker').then(response => {
    if (!response.ok) throw new Error('HTTP ' + response.status);
    return response.arrayBuffer();
}).then(data => postMessage(data))
  .catch(error => postMessage({error: 'Worker fetch failed: ' + error}));
"""


def trace(root: Path, label: str) -> tuple[str, ...]:
    # Separate logs per thread keep syscall arguments and results on one line.
    return ("strace", "-ff", "-qq", "-y", "-s", "512", "-e", "trace=%file,fchdir,pwrite64",
            "-o", str(root / label))


# This fixture uses plain paths. Reject escaped or truncated operands instead
# of guessing where a successful operation took place.
_PATH_ARG = re.compile(r'(?:(AT_FDCWD|-?\d+)(?:<(/[^<>\\]*)>)?, )?"([^"\\]+)"(?=, |\))')


def _changed_paths(call: str, cwd: Path) -> list[Path]:
    op, _, args = call.partition("(")
    paths = []
    for i in range(2 if op.startswith(("rename", "link", "symlink")) else 1):
        match = _PATH_ARG.match(args)
        if not match:
            raise AssertionError(f"unresolved path in {call}")
        fd, directory, name = match.groups()
        args = args[match.end():].removeprefix(", ")
        path = Path(name)
        target = i == 0 and op.startswith("symlink")
        if not target and not path.is_absolute():
            if fd not in (None, "AT_FDCWD") and not directory:
                raise AssertionError(f"unresolved directory fd in {call}")
            path = (Path(directory) if directory else cwd) / path
        paths.append(path)
    if op.startswith("symlink"):
        # A relative symlink target is interpreted from the link's directory.
        paths[0] = paths[1].parent / paths[0]
    return paths


def check_trace(root: Path, label: str, profile: Path, expected_partitions: int, bodies: int,
                *, cwd: Path = REPO_ROOT) -> None:
    profile = profile.resolve()
    writes: Counter[Path] = Counter()
    opened_profile = False
    for log in root.glob(f"{label}.*"):
        for line in log.read_text().splitlines():
            if str(root / "system-tmp") in line:
                raise AssertionError(f"{label} used the system temp directory: {line}")
            call, _, result = line.rpartition(" = ")
            if result.startswith("-1 "):
                continue
            # The per-thread traces cannot order changes to a shared cwd.
            if result == "0" and call.startswith(("chdir(", "fchdir(")):
                raise AssertionError(f"{label} changed the working directory: {line}")
            if result == "0" and call.startswith(("mkdir", "rename", "link", "symlink", "unlink", "rmdir")):
                for path in _changed_paths(call, cwd):
                    # Check the directory entry itself. Following a final symlink
                    # could hide an outside link that points back into the profile.
                    entry = Path(os.path.normpath(path.parent.resolve() / path.name))
                    if not entry.is_relative_to(profile):
                        raise AssertionError(f"{label} changed a path outside the profile: {line}")
            writing = call.startswith("pwrite64(")
            if writing or re.match(r"open\w*\(.*\bO_(RDWR|WRONLY|CREAT|TRUNC|TMPFILE)\b|creat\(", call):
                # -y annotates the input fd for pwrite64 and the returned fd for open.
                fd = call.removeprefix("pwrite64(") if writing else result
                match = re.match(r"\d+<(/[^<>\\]+)>(\(deleted\))?", fd)
                if not match:
                    raise AssertionError(f"{label} unresolved writable file: {line}")
                path = Path(os.path.normpath(match[1]))
                if not path.is_relative_to(profile):
                    raise AssertionError(f"{label} wrote outside the profile: {line}")
                if not writing:
                    opened_profile = True
                elif match[2] and path.parent.name.startswith("moli-storage-") and path.parent.parent == profile:
                    writes[path] += int(result)
    if not opened_profile:
        raise AssertionError(f"{label} trace has no writable profile files")
    partitions = {path.parent for path in writes}
    if (len(partitions) != expected_partitions or len(writes) != len(partitions)
            or any(size < bodies * SIZE for size in writes.values())):
        raise AssertionError(f"{label} expected {expected_partitions} partitions with one anonymous file "
                             f"and at least {bodies * SIZE} bytes each: {writes}")
    if list(profile.glob("moli-storage-*")) or list(profile.glob("moli-import-*")):
        raise AssertionError(f"{label} leaked partition scratch after shutdown")
    print(f"{label}: writing_partitions={len(partitions)} anonymous_files={len(writes)} "
          f"anonymous_bytes_written={sum(writes.values())}")


async def _exercise_cdp(pw: Playwright, endpoint: str, url: str) -> None:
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


async def check_serve(root: Path, url: str, env: dict[str, str], *, timeout_seconds: float = 30) -> None:
    profile = root / "serve-profile"
    server = None
    try:
        async with asyncio.timeout(timeout_seconds):
            server = await start_moli_serve(
                extra_args=("--profile-dir", str(profile)), env_overrides=env,
                command_prefix=trace(root, "serve"),
            )
            endpoint = await wait_for_browser_endpoint(server)
            async with async_playwright() as pw:
                # Let Playwright cancel pending calls before its transport closes.
                await asyncio.create_task(_exercise_cdp(pw, endpoint, url))
            if await asyncio.wait_for(server.process.wait(), 10) != 0:
                raise AssertionError(server.logs[-10:])
    finally:
        await stop_browser(server)
    check_trace(root, "serve", profile, 2, 4)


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

    await check_serve(root, url, env)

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
                   cwd=REPO_ROOT, env=os.environ | env, check=True, timeout=30)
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
        (site / "worker.js").write_text(WORKER)
        handler = partial(SimpleHTTPRequestHandler, directory=site)
        with ThreadingHTTPServer(("127.0.0.1", 0), handler) as http:
            threading.Thread(target=http.serve_forever, daemon=True).start()
            try:
                asyncio.run(exercise(root, f"http://127.0.0.1:{http.server_port}/"))
            finally:
                http.shutdown()


if __name__ == "__main__":
    main()
