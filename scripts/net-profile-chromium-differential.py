#!/usr/bin/env python3
"""Record what real Chromium and Moli send on the wire, per request class.

Loopback only: two HTTPS origins on 127.0.0.1 (HTTP/2 or HTTP/1.1-only), and
optionally an HTTP CONNECT or SOCKS5 proxy in front of them. The same page is
loaded by Chromium (launched with the URL, no automation protocol) and by
`moli fetch` with `--net-profile default` and `--net-profile chrome`.

  uv run --no-project --with h2 --with cryptography python \\
    scripts/net-profile-chromium-differential.py capture --client chromium \\
    --chromium /path/to/chrome --mode h2 --out out/
  ... capture --client moli-chrome --moli target/release/moli --mode h2 --out out/
  ... table out/chromium-h2-direct.json out/moli-default-h2-direct.json \\
            out/moli-chrome-h2-direct.json

Chromium captures are kept as fixtures in
moli-fetch/src/tests/wire_recorder/fixtures/ (name carries the version).
"""

from __future__ import annotations

import argparse
import datetime
import json
import socket
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from net_profile_wire import normalize  # noqa: E402


def write_certs(directory: Path) -> tuple[Path, Path, Path]:
    from cryptography import x509
    from cryptography.hazmat.primitives import hashes, serialization
    from cryptography.hazmat.primitives.asymmetric import ec
    from cryptography.x509.oid import NameOID
    import ipaddress

    now = datetime.datetime.now(datetime.timezone.utc)
    ca_key = ec.generate_private_key(ec.SECP256R1())
    ca_name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "wire capture CA")])
    ca = (x509.CertificateBuilder().subject_name(ca_name).issuer_name(ca_name)
          .public_key(ca_key.public_key()).serial_number(x509.random_serial_number())
          .not_valid_before(now - datetime.timedelta(days=1))
          .not_valid_after(now + datetime.timedelta(days=2))
          .add_extension(x509.BasicConstraints(ca=True, path_length=None), critical=True)
          .add_extension(x509.KeyUsage(True, False, False, False, False, True, True, False,
                                       False), critical=True)
          .sign(ca_key, hashes.SHA256()))
    key = ec.generate_private_key(ec.SECP256R1())
    leaf = (x509.CertificateBuilder()
            .subject_name(x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "localhost")]))
            .issuer_name(ca_name).public_key(key.public_key())
            .serial_number(x509.random_serial_number())
            .not_valid_before(now - datetime.timedelta(days=1))
            .not_valid_after(now + datetime.timedelta(days=2))
            .add_extension(x509.SubjectAlternativeName([
                x509.DNSName("localhost"), x509.IPAddress(ipaddress.ip_address("127.0.0.1"))]),
                critical=False)
            .add_extension(x509.ExtendedKeyUsage([x509.ExtendedKeyUsageOID.SERVER_AUTH]),
                           critical=False)
            .sign(ca_key, hashes.SHA256()))
    pem = serialization.Encoding.PEM
    paths = directory / "ca.pem", directory / "cert.pem", directory / "key.pem"
    paths[0].write_bytes(ca.public_bytes(pem))
    paths[1].write_bytes(leaf.public_bytes(pem))
    paths[2].write_bytes(key.private_bytes(pem, serialization.PrivateFormat.PKCS8,
                                           serialization.NoEncryption()))
    return paths


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def capture(args: argparse.Namespace) -> int:
    # Only capturing needs the h2 package; `table` runs on the stdlib.
    from net_profile_wire import proxy, scenario, server
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    tag = f"{args.client}-{args.mode}-{args.proxy}{args.tag}"
    log = out / f"{tag}.jsonl"
    log.unlink(missing_ok=True)
    with tempfile.TemporaryDirectory(prefix="wire-certs-") as tmp:
        ca, cert, key = write_certs(Path(tmp))
        alpn = ["h2", "http/1.1"] if args.mode == "h2" else ["http/1.1"]
        ctx = server.server_context(cert, key, alpn)
        recorder = server.Recorder(log)
        ports = {"A": free_port(), "B": free_port()}
        route = scenario.router(ports["B"])
        listeners = [server.serve(ports[n], ctx, recorder, route, n) for n in ports]
        proxy_url = None
        if args.proxy != "direct":
            ports["P"] = free_port()
            start = proxy.start_http_connect if args.proxy == "http" else proxy.start_socks5
            listeners.append(start(ports["P"], recorder))
            scheme = "http" if args.proxy == "http" else "socks5"
            proxy_url = f"{scheme}://127.0.0.1:{ports['P']}"
        url = f"https://localhost:{ports['A']}/"
        try:
            if args.client == "chromium":
                result = scenario.run_chromium(args.chromium, url, log, proxy_url,
                                               args.chromium_arg)
                version = subprocess.run([args.chromium, "--version"], capture_output=True,
                                         text=True, timeout=30).stdout.strip()
            else:
                result = scenario.run_moli(args.moli, url, ca, args.client.removeprefix("moli-"),
                                           proxy_url)
                version = subprocess.run([args.moli, "--version"], capture_output=True,
                                         text=True, timeout=30).stdout.strip()
        finally:
            for listener in listeners:
                listener.close()
    view = normalize.normalize(normalize.load(log) if log.exists() else [], ports)
    view.update(client=args.client, version=version, mode=args.mode, proxy_mode=args.proxy,
                run=result)
    (out / f"{tag}.json").write_text(json.dumps(view, indent=1, sort_keys=True) + "\n")
    print(f"{tag}: {len(view['requests'])} request classes, "
          f"{view['connections']} connections, run={json.dumps(result)[:300]}")
    return 0


def table(args: argparse.Namespace) -> int:
    chrome, default, profile = (json.loads(Path(p).read_text()) for p in args.files)
    lines = [f"### {chrome['mode']} / {chrome.get('proxy_mode', 'direct')}: {chrome['version']} vs "
             f"Moli `{default['version']}`", "",
             "| request class | Chrome (h2 priority) | Moli default: differences "
             "| Moli `--net-profile chrome`: differences |", "|---|---|---|---|"]
    for name in normalize.CLASSES.values():
        c = chrome["requests"].get(name)
        if c is None:
            continue
        pri = normalize._pri(c["h2_priority"]) if c["proto"] == "h2" else c["proto"]
        cells = ["; ".join(normalize.diff_request(c, view["requests"].get(name))) or "match"
                 for view in (default, profile)]
        lines.append(f"| {name} | {pri} | {cells[0]} | {cells[1]} |")
    for conn in ("page_connection", "websocket_connection"):
        cells = ["<br>".join(normalize.tls_diff(chrome[conn], view[conn])) or "match"
                 for view in (default, profile)]
        lines.append(f"| TLS + h2 preface: {conn.replace('_', ' ')} | "
                     f"{(chrome[conn] or {}).get('tls', {}).get('ja4')} | {cells[0]} | {cells[1]} |")
    if chrome.get("proxy_mode", "direct") != "direct":
        lines += ["", "Proxy handshake:", ""]
        for view in (chrome, default, profile):
            lines.append(f"- {view['client']}: `{normalize.pretty(view['proxy'][:1])}`")
    lines += ["", "Chrome header order per class:", ""]
    for name in normalize.CLASSES.values():
        if name in chrome["requests"]:
            lines.append(f"- {name}: {', '.join(chrome['requests'][name]['header_names'])}")
    text = "\n".join(lines) + "\n"
    if args.output:
        Path(args.output).write_text(text)
    print(text)
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    cap = sub.add_parser("capture")
    cap.add_argument("--client", required=True,
                     choices=["chromium", "moli-default", "moli-chrome"])
    cap.add_argument("--mode", choices=["h2", "h1"], default="h2")
    cap.add_argument("--proxy", choices=["direct", "http", "socks5"], default="direct")
    cap.add_argument("--chromium", default="chromium")
    cap.add_argument("--chromium-arg", action="append", default=[],
                     help="extra Chromium switch (experiments only, not for fixtures)")
    cap.add_argument("--tag", default="", help="suffix for the output file names")
    cap.add_argument("--moli", default="target/release/moli")
    cap.add_argument("--out", required=True)
    tab = sub.add_parser("table")
    tab.add_argument("files", nargs=3, metavar="CAPTURE",
                     help="chromium, moli-default and moli-chrome captures")
    tab.add_argument("--output")
    args = parser.parse_args()
    return capture(args) if args.command == "capture" else table(args)


if __name__ == "__main__":
    sys.exit(main())
