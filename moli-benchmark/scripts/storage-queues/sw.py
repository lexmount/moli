"""Use the production fetch entry point for a persistent worker in both versions."""

import json
import os
import select
import tempfile

from pipe import browser_env, clock


def fetch(binary, mode, profile, s, url, work, root):
    loading = mode != "service"
    expr = work + "(" + json.dumps(mode) + ")"
    cmd = [
        str(binary),
        "fetch",
        url + ("/offline" if loading else "/"),
        "--profile-dir",
        str(profile),
        "--http-no-proxy",
        "*",
        "--eval",
        expr,
        "--timeout-ms",
        "45000",
    ]
    env = browser_env(root)
    with tempfile.TemporaryFile(dir=root) as f:
        actions = [
            (os.POSIX_SPAWN_DUP2, f.fileno(), 1),
            (
                os.POSIX_SPAWN_OPEN,
                2,
                str(root / "browser.log"),
                os.O_WRONLY | os.O_CREAT | os.O_APPEND,
                0o600,
            ),
        ]
        t = clock()
        pid = os.posix_spawn(cmd[0], cmd, env, file_actions=actions)
        with os.fdopen(os.pidfd_open(pid), "rb", buffering=0) as done:
            if not select.select([done], [], [], 80)[0]:
                os.kill(pid, 9)
                os.waitpid(pid, 0)
                raise TimeoutError("SW fetch")
        _, status, u = os.wait4(pid, 0)
        dt = clock() - t
        f.seek(0)
        raw = f.read()
        if status:
            raise RuntimeError(("SW fetch", status, raw[:200]))
    out = json.loads(raw)
    if loading and ("/offline" in s.requests or out.pop("title") != "restored"):
        raise AssertionError(("SW fallback", s.requests))
    return dict(
        wall_ms=dt,
        active_ms=dt,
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
        server_requests=len(s.requests),
        sw_script_gets=s.requests.count("/sw.js"),
        **out,
    )
