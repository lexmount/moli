#!/usr/bin/env python3
"""Measure Linux HTTP cache hits, writes, and retention between browser runs."""

from argparse import ArgumentParser
from http.server import ThreadingHTTPServer
import importlib.util
import json
from pathlib import Path
import tempfile
import threading

spec = importlib.util.spec_from_file_location(
    "probe_body_storage", Path(__file__).with_name("probe-body-storage.py"))
body = importlib.util.module_from_spec(spec)
spec.loader.exec_module(body)


class CacheServer(body.LocalBodyServer):
    def send_head(self, content_type, size):
        if self.path not in ("/payload", "/alt"):
            super().send_head(content_type, size)
            return
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Cache-Control", "public, max-age=600")
        self.send_header("Content-Length", str(size))
        self.end_headers()

    def do_GET(self):
        if self.path == "/alt":
            self.path = "/payload"
        if self.path == "/payload":
            with self.server.state:
                self.server.network_requests += 1
        super().do_GET()


def measure(binary, root, server, policy, paths, *, legacy=False, retain_hit=False):
    argv = []
    if policy == "profile":
        argv += ["--profile-dir", str(root / "profile")]
    if policy == "explicit":
        argv += ["--http-cache-dir", str(root / "explicit")]
    if policy == "temporary" and legacy:
        argv += ["--http-cache-dir", str(root / "ttl")]
    with server.state:
        server.network_requests = 0
    sizes = json.dumps(paths)
    expected = server.total * len(paths)
    snapshot = """
        retained = await (await fetch("/payload")).blob();
        retainedSize = retained.size;
    """ if retain_hit else ""
    verify_snapshot = """
        if (await check(retained) !== retainedSize) throw Error("evicted body changed");
    """ if retain_hit else ""
    sample = body.sample(binary, root, server, body.READ_STREAM + body.READ_BLOB + f"""
        let total = 0, retained, retainedSize;
        for (const [index, path] of {sizes}.entries()) {{
            total += await read((await fetch(path)).body);
            if (index === 0) {{
                {snapshot}
            }}
        }}
        {verify_snapshot}
        return total;
    """,
                         argv=argv, expected_total=expected)
    return dict(sample, requests=server.network_requests)


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("disk", type=Path)
    parser.add_argument("--size-mib", nargs="+", type=int, default=[8, 64])
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--legacy", action="store_true",
                        help="simulate temporary policy using an explicit directory")
    args = parser.parse_args()
    policies = ("temporary", "profile", "explicit")
    if args.legacy:
        policies = ("disabled", *policies)
    with ThreadingHTTPServer(("127.0.0.1", 0), CacheServer) as server:
        server.state = threading.Lock()
        threading.Thread(target=server.serve_forever, daemon=True).start()
        for size in args.size_mib:
            server.total = size * 1024 * 1024
            for policy in policies:
                for run in range(1, args.runs + 1):
                    with tempfile.TemporaryDirectory(dir=args.disk) as folder:
                        root = Path(folder).resolve()
                        for phase in ("first", "restart"):
                            observed = measure(args.binary.resolve(), root, server,
                                               policy, ["/payload", "/payload"], legacy=args.legacy)
                            expected = {"disabled": 2, "temporary": 1, "profile": 1, "explicit": 1}
                            if phase == "restart" and policy in ("profile", "explicit"):
                                expected[policy] = 0
                            assert observed["requests"] == expected[policy], (observed, policy, phase)
                            assert not list(root.glob("moli-storage-*")), "temporary partition leaked"
                            if args.legacy and policy == "temporary":
                                import shutil
                                shutil.rmtree(root / "ttl")
                            print(json.dumps(dict(observed, policy=policy, phase=phase,
                                                  size_mib=size, run=run)), flush=True)
        for policy in ("temporary", "profile"):
            if args.legacy and policy == "temporary":
                continue
            server.total = 64 * 1024 * 1024
            with tempfile.TemporaryDirectory(dir=args.disk) as folder:
                observed = measure(args.binary.resolve(), Path(folder).resolve(), server,
                                   policy, ["/payload", "/alt", "/payload"], retain_hit=True)
                assert observed["requests"] == 3, (observed, "eviction")
                print(json.dumps(dict(observed, policy=policy, phase="eviction",
                                      size_mib=64)), flush=True)
        server.shutdown()


if __name__ == "__main__":
    main()
