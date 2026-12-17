"""Loopback HTTP CONNECT and SOCKS5 proxies that record the proxy handshake.

Both tunnel to 127.0.0.1 only (any requested host is mapped to loopback), so
a misconfigured client can never reach the public network through them.
"""

from __future__ import annotations

import socket
import struct
import threading

from .server import Recorder


def _pipe(a: socket.socket, b: socket.socket) -> None:
    def copy(src: socket.socket, dst: socket.socket) -> None:
        try:
            while data := src.recv(65536):
                dst.sendall(data)
        except OSError:
            pass
        finally:
            for s in (src, dst):
                try:
                    s.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass

    threading.Thread(target=copy, args=(b, a), daemon=True).start()
    copy(a, b)


def _listen(port: int, handler, recorder: Recorder) -> socket.socket:
    listener = socket.create_server(("127.0.0.1", port))
    listener.settimeout(0.5)

    def loop() -> None:
        while listener.fileno() != -1:
            try:
                raw, _ = listener.accept()
            except TimeoutError:
                continue
            except OSError:
                return
            raw.settimeout(20)
            threading.Thread(target=_guard, args=(handler, raw, recorder), daemon=True).start()

    threading.Thread(target=loop, daemon=True).start()
    return listener


def _guard(handler, raw: socket.socket, recorder: Recorder) -> None:
    try:
        handler(raw, recorder)
    except (OSError, ValueError) as error:
        recorder.write({"event": "proxy-error", "error": str(error)})
    finally:
        raw.close()


def _connect_loopback(port: int) -> socket.socket:
    upstream = socket.create_connection(("127.0.0.1", port), timeout=20)
    return upstream


def http_connect(raw: socket.socket, recorder: Recorder) -> None:
    head = b""
    while b"\r\n\r\n" not in head:
        chunk = raw.recv(4096)
        if not chunk:
            return
        head += chunk
    head, _, rest = head.partition(b"\r\n\r\n")
    lines = head.decode("latin-1").split("\r\n")
    fields = [[n, v.strip()] for n, _, v in (line.partition(":") for line in lines[1:])]
    recorder.write({"event": "proxy", "kind": "http-connect", "request_line": lines[0],
                    "fields": fields})
    method, target, _ = lines[0].split(" ", 2)
    if method != "CONNECT":
        raw.sendall(b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\n\r\n")
        return
    port = int(target.rsplit(":", 1)[1])
    upstream = _connect_loopback(port)
    raw.sendall(b"HTTP/1.1 200 Connection established\r\n\r\n")
    if rest:
        upstream.sendall(rest)
    _pipe(raw, upstream)


def _recv_exact(raw: socket.socket, n: int) -> bytes:
    data = b""
    while len(data) < n:
        chunk = raw.recv(n - len(data))
        if not chunk:
            raise ConnectionError("SOCKS client closed")
        data += chunk
    return data


def socks5(raw: socket.socket, recorder: Recorder) -> None:
    version, count = _recv_exact(raw, 2)
    methods = list(_recv_exact(raw, count))
    if version != 5:
        raise ValueError(f"SOCKS version {version}")
    raw.sendall(b"\x05\x00")
    _, cmd, _, atyp = _recv_exact(raw, 4)
    if atyp == 1:
        host = socket.inet_ntoa(_recv_exact(raw, 4))
    elif atyp == 3:
        host = _recv_exact(raw, _recv_exact(raw, 1)[0]).decode("latin-1")
    elif atyp == 4:
        host = socket.inet_ntop(socket.AF_INET6, _recv_exact(raw, 16))
    else:
        raise ValueError(f"SOCKS address type {atyp}")
    (port,) = struct.unpack("!H", _recv_exact(raw, 2))
    recorder.write({"event": "proxy", "kind": "socks5", "methods": methods, "command": cmd,
                    "address_type": atyp, "host": host, "port": port})
    upstream = _connect_loopback(port)
    raw.sendall(b"\x05\x00\x00\x01\x7f\x00\x00\x01" + struct.pack("!H", port))
    _pipe(raw, upstream)


def start_http_connect(port: int, recorder: Recorder) -> socket.socket:
    return _listen(port, http_connect, recorder)


def start_socks5(port: int, recorder: Recorder) -> socket.socket:
    return _listen(port, socks5, recorder)
