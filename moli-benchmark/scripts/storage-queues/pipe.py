"""Use CDP on an inherited pipe. Record the server process and its threads through wait4 and smaps."""

import fcntl
import http.server
import json
import os
import select
import signal
import socket
import sys
import threading
import time
from pathlib import Path


def clock():
    return time.perf_counter_ns() / 1e6


WORKER = b"""self.addEventListener('fetch',e=>{
 if(new URL(e.request.url).pathname==='/offline')e.respondWith(new Response('<!doctype html><title>restored</title>',{headers:{'Content-Type':'text/html'}}))
})"""
SYNC = Path(__file__).with_name("sync.js").read_bytes()


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        self.server.requests.append(self.path)
        code, kind, data = (
            200,
            "text/html",
            b"<!doctype html><meta charset=utf-8><title>bench</title><p>local benchmark</p>",
        )
        if self.path == "/sw.js":
            kind, data = "text/javascript", WORKER
        if self.path == "/sync.js":
            kind, data = "text/javascript", SYNC
        if self.server.offline or self.path == "/offline":
            code, data = 503, b"<title>network fallback</title>"
        self.send_response(code)
        self.send_header("Content-type", kind)
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def browser_env(root):
    env = {
        k: v
        for k, v in os.environ.items()
        if not k.lower().endswith("_proxy")
        and k
        not in (
            "RUST_LOG",
            "RUST_BACKTRACE",
            "RAYON_NUM_THREADS",
            "TOKIO_WORKER_THREADS",
        )
    }
    env["TMPDIR"] = str(root)
    return env


def delayed(binary, root, syscalls, delay):
    """Trace only this disposable Moli process, leaving the host filesystem alone."""
    import shlex

    runner = root / "slow-storage"
    runner.write_text(
        "#!/bin/sh\nexec strace -D -q -f -e trace="
        + syscalls
        + " -e inject="
        + syscalls
        + ":delay_exit="
        + delay
        + " -o "
        + shlex.quote(str(root / "syncs.log"))
        + " "
        + shlex.quote(str(binary))
        + ' "$@"\n'
    )
    runner.chmod(0o700)
    return runner


class Browser:
    def __init__(self, binary, profile, root):
        self.out = {}
        self.session = None
        self.seq = 0
        self.buf = bytearray()
        self.events = []
        self.pid = None
        self.log = root / "browser.log"
        self.sender, a = socket.socketpair()
        self.receiver, b = socket.socketpair()
        self.sender.settimeout(150)
        self.receiver.settimeout(150)
        sources = [fcntl.fcntl(t, fcntl.F_DUPFD_CLOEXEC, 5) for t in (a, b)]
        actions = [(os.POSIX_SPAWN_DUP2, fd, idx + 3) for idx, fd in enumerate(sources)]
        actions.append((os.POSIX_SPAWN_OPEN, 1, os.devnull, os.O_WRONLY, 0))
        actions += [
            (
                os.POSIX_SPAWN_OPEN,
                2,
                str(self.log),
                os.O_WRONLY | os.O_CREAT | os.O_APPEND,
                0o600,
            )
        ]
        cmd = [
            str(binary),
            "serve",
            "--remote-debugging-pipe",
            "--timeout",
            "60",
            "--http-no-proxy",
            "*",
        ]
        if profile:
            cmd += ["--profile-dir", str(profile)]
        env = browser_env(root)
        self.t0 = clock()
        self.pid = os.posix_spawn(cmd[0], cmd, env, file_actions=actions)
        for fd in sources:
            os.close(fd)
        a.close()
        b.close()

    def __enter__(self):
        try:
            self.cmd("Browser.getVersion")
            self.out["start_ms"] = clock() - self.t0
            return self
        except BaseException:
            self.__exit__(*sys.exc_info())
            raise

    def send(self, name, params=None, page=False):
        self.seq += 1
        cmd = {"id": self.seq, "method": name, "params": params or {}}
        if page:
            cmd["sessionId"] = self.session
        self.sender.sendall(json.dumps(cmd, separators=(",", ":")).encode() + b"\0")

    def receive(self):
        while b"\0" not in self.buf:
            block = self.receiver.recv(65536)
            if not block:
                raise EOFError("browser closed")
            self.buf.extend(block)
        line, _, self.buf = self.buf.partition(b"\0")
        return json.loads(line)

    def cmd(self, name, params=None, page=False):
        self.send(name, params, page)
        deadline = clock() + 150000
        while clock() < deadline:
            msg = self.receive()
            if msg.get("id") == self.seq:
                if "error" in msg:
                    raise RuntimeError((name, msg["error"]))
                return msg.get("result")
            self.events.append(msg)
        raise TimeoutError(name)

    def evaluate(self, expression):
        msg = self.cmd(
            "Runtime.evaluate",
            {"expression": expression, "awaitPromise": True, "returnByValue": True},
            True,
        )
        if "exceptionDetails" in msg:
            raise RuntimeError(msg["exceptionDetails"])
        return msg["result"]["value"]

    def navigate(self, url, context=None):
        t = clock()
        params = {"url": "about:blank"}
        if context is not None:
            params["browserContextId"] = context
        target = self.cmd("Target.createTarget", params)["targetId"]
        self.session = self.cmd(
            "Target.attachToTarget", {"targetId": target, "flatten": True}
        )["sessionId"]
        self.cmd("Page.enable", page=True)
        self.cmd("Runtime.enable", page=True)
        self.out["target_ms"] = clock() - t
        self.events.clear()
        t = clock()
        result = self.cmd("Page.navigate", {"url": url}, True)
        if result.get("errorText"):
            raise RuntimeError(result)
        while not any(
            e.get("method") == "Page.loadEventFired"
            and e.get("sessionId") == self.session
            for e in self.events
        ):
            self.events.append(self.receive())
        self.out["nav_ms"] = clock() - t
        self.out["to_load_ms"] = clock() - self.t0
        title = self.evaluate("document.title")
        if title != ("restored" if url.endswith("/offline") else "bench"):
            raise RuntimeError((title, url))

    def memory(self):
        d = Path("/proc") / str(self.pid)
        stats = {
            l.split(":", 1)[0]: l.split(":", 1)[1].strip().split()[0]
            for l in (d / "smaps_rollup").read_text().splitlines()
            if l.startswith(("Rss:", "Pss:", "Private_Dirty:"))
        }
        for field in ("Rss", "Pss", "Private_Dirty"):
            self.out[field.lower() + "_kib"] = int(stats[field])
        self.out["threads"] = int(
            next(
                l.split()[1]
                for l in (d / "status").read_text().splitlines()
                if l.startswith("Threads:")
            )
        )
        self.out["files"] = len(list((d / "fd").iterdir()))
        children = set()
        for p in (d / "task").glob("*/children"):
            try:
                children.update(p.read_text().split())
            except (FileNotFoundError, ProcessLookupError):
                pass
        self.out["children"] = len(children)
        if self.out["children"]:
            raise RuntimeError("unexpected helper process")

    def __exit__(self, typ, *args):
        try:
            if typ is None:
                t = clock()
                self.memory()
                self.out["sampling_ms"] = clock() - t
                t = clock()
                self.send("Browser.close")
                with os.fdopen(os.pidfd_open(self.pid), "rb", buffering=0) as done:
                    if not select.select([done], [], [], 25)[0]:
                        raise TimeoutError("Browser.close")
                _, status, u = os.wait4(self.pid, 0)
                self.pid = None
                end = clock()
                if status:
                    with self.log.open("rb") as diagnostic:
                        diagnostic.seek(max(0, self.log.stat().st_size - 2048))
                        reason = diagnostic.read().decode(errors="replace")
                    raise RuntimeError(
                        ("exit", os.waitstatus_to_exitcode(status), reason)
                    )
                self.out.update(
                    exit_ms=end - t,
                    wall_ms=end - self.t0,
                    peak_kib=u.ru_maxrss,
                    user_ms=1000 * u.ru_utime,
                    sys_ms=1000 * u.ru_stime,
                    cpu_ms=1000 * (u.ru_utime + u.ru_stime),
                    voluntary=u.ru_nvcsw,
                    involuntary=u.ru_nivcsw,
                    csw=u.ru_nvcsw + u.ru_nivcsw,
                    write_kib=u.ru_oublock / 2,
                    read_kib=u.ru_inblock / 2,
                    minor_faults=u.ru_minflt,
                    major_faults=u.ru_majflt,
                )
        finally:
            if self.pid:
                try:
                    os.kill(self.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                os.waitpid(self.pid, 0)
            self.sender.close()
            self.receiver.close()


def server():
    httpd = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    httpd.requests = []
    httpd.offline = False
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd, "http://127.0.0.1:" + str(httpd.server_port)
