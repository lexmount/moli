"""Loopback HTTPS recorder for real Chromium and Moli.

Each TLS connection records the raw ClientHello (peeked before OpenSSL reads
it), the negotiated ALPN and, per request, the method, path and header fields
in wire order. HTTP/2 frames are parsed from the plaintext before the `h2`
library sees them, so SETTINGS order, WINDOW_UPDATE, PRIORITY frames and
HEADERS priority fields are exact. Responses come from `route(...)`.
"""

from __future__ import annotations

import base64
import hashlib
import json
import socket
import ssl
import struct
import threading
import time
from pathlib import Path
from typing import Callable

import h2.config
import h2.connection
import h2.events
import h2.exceptions
import hpack

from . import tls

PREFACE = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n"
WS_GUID = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
# (status, headers, body); body None => connection-level behaviour by caller.
Response = tuple[int, list[tuple[str, str]], bytes]
Router = Callable[[dict], Response]


class Recorder:
    """Thread-safe JSONL sink: one line per connection or event."""

    def __init__(self, path: Path):
        self.path = path
        self.lock = threading.Lock()
        self.seq = 0

    def next_id(self) -> int:
        with self.lock:
            self.seq += 1
            return self.seq

    def write(self, record: dict) -> None:
        record["t"] = round(time.monotonic(), 4)
        with self.lock, self.path.open("a") as out:
            out.write(json.dumps(record) + "\n")


class H2FrameTap:
    """Parses client->server HTTP/2 frames for the record."""

    def __init__(self, emit: Callable[[dict], None]):
        self.buf = b""
        self.preface_seen = False
        self.decoder = hpack.Decoder()
        self.block: dict | None = None
        self.emit = emit
        self.frames = 0

    def feed(self, data: bytes) -> None:
        self.buf += data
        if not self.preface_seen:
            if len(self.buf) < len(PREFACE):
                return
            self.buf = self.buf[len(PREFACE):]
            self.preface_seen = True
        while len(self.buf) >= 9:
            length = int.from_bytes(self.buf[:3], "big")
            if len(self.buf) < 9 + length:
                return
            ftype, flags = self.buf[3], self.buf[4]
            sid = int.from_bytes(self.buf[5:9], "big") & 0x7FFFFFFF
            payload = self.buf[9:9 + length]
            self.buf = self.buf[9 + length:]
            self.frames += 1
            self.frame(ftype, flags, sid, payload)

    def frame(self, ftype: int, flags: int, sid: int, payload: bytes) -> None:
        seq = self.frames
        if ftype == 4 and not flags & 1:
            settings = [list(struct.unpack_from("!HI", payload, i))
                        for i in range(0, len(payload), 6)]
            self.emit({"frame": "SETTINGS", "seq": seq, "settings": settings})
        elif ftype == 8:
            inc = int.from_bytes(payload[:4], "big") & 0x7FFFFFFF
            self.emit({"frame": "WINDOW_UPDATE", "seq": seq, "stream": sid, "increment": inc})
        elif ftype == 2:
            self.emit({"frame": "PRIORITY", "seq": seq, "stream": sid,
                       "priority": _priority(payload)})
        elif ftype in (3, 7):
            code = int.from_bytes(payload[-4:] if ftype == 3 else payload[4:8], "big")
            self.emit({"frame": "RST_STREAM" if ftype == 3 else "GOAWAY", "seq": seq,
                       "stream": sid, "error_code": code})
        elif ftype == 1:
            p, pad = 0, 0
            if flags & 0x8:
                pad, p = payload[0], 1
            priority = None
            if flags & 0x20:
                priority, p = _priority(payload[p:p + 5]), p + 5
            self.block = {"stream": sid, "flags": flags, "priority": priority, "seq": seq,
                          "fragment": payload[p:len(payload) - pad]}
            if flags & 0x4:
                self._finish()
        elif ftype == 9 and self.block is not None:
            self.block["fragment"] += payload
            if flags & 0x4:
                self._finish()

    def _finish(self) -> None:
        block, self.block = self.block, None
        fields = self.decoder.decode(block.pop("fragment"), raw=True)
        block["fields"] = [[k.decode("latin-1"), v.decode("latin-1")] for k, v in fields]
        self.emit({"frame": "HEADERS", **block})


def _priority(raw: bytes) -> dict:
    dep = int.from_bytes(raw[:4], "big")
    return {"exclusive": bool(dep >> 31), "depends_on": dep & 0x7FFFFFFF, "weight": raw[4] + 1}


def server_context(cert: Path, key: Path, alpn: list[str] | None,
                   max_version: ssl.TLSVersion | None = None) -> ssl.SSLContext:
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(cert, key)
    if alpn:
        ctx.set_alpn_protocols(alpn)
    if max_version is not None:
        ctx.maximum_version = max_version
    return ctx


def serve(port: int, ctx: ssl.SSLContext, recorder: Recorder, router: Router,
          name: str, ready: threading.Event | None = None) -> socket.socket:
    """Accept loop on 127.0.0.1:port in a daemon thread; returns the listener."""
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
            threading.Thread(target=connection, daemon=True,
                             args=(raw, ctx, recorder, router, name)).start()

    threading.Thread(target=loop, daemon=True).start()
    if ready:
        ready.set()
    return listener


def connection(raw: socket.socket, ctx: ssl.SSLContext, recorder: Recorder,
               router: Router, name: str) -> None:
    cid = recorder.next_id()
    emit = lambda record: recorder.write({"conn": cid, **record})  # noqa: E731
    try:
        hello = tls.parse_client_hello(tls.peek_client_hello(raw))
        raw.settimeout(15)
        conn = ctx.wrap_socket(raw, server_side=True)
    except (OSError, ValueError, ssl.SSLError) as error:
        emit({"event": "tls-failed", "server": name, "error": str(error)})
        raw.close()
        return
    alpn = conn.selected_alpn_protocol()
    emit({"event": "connection", "server": name, "alpn": alpn, "tls_version": conn.version(),
          "client_hello": hello, "summary": tls.summary(hello)})
    try:
        if alpn == "h2":
            serve_h2(conn, emit, router, name)
        else:
            serve_h1(conn, emit, router, name)
    except (OSError, ValueError, h2.exceptions.ProtocolError) as error:
        emit({"event": "closed", "error": str(error)})
    finally:
        conn.close()


def serve_h2(conn: ssl.SSLSocket, emit, router: Router, name: str) -> None:
    tap = H2FrameTap(emit)
    h2c = h2.connection.H2Connection(h2.config.H2Configuration(
        client_side=False, header_encoding="latin-1", validate_inbound_headers=False))
    h2c.initiate_connection()
    conn.sendall(h2c.data_to_send())
    while True:
        data = conn.recv(65536)
        if not data:
            return
        tap.feed(data)
        for event in h2c.receive_data(data):
            if isinstance(event, h2.events.DataReceived):
                h2c.acknowledge_received_data(event.flow_controlled_length, event.stream_id)
            if isinstance(event, h2.events.RequestReceived):
                fields = dict(event.headers)
                request = {"proto": "h2", "server": name, "method": fields[":method"],
                           "path": fields[":path"], "headers": event.headers}
                status, headers, body = router(request)
                h2c.send_headers(event.stream_id, [(":status", str(status)), *headers,
                                                   ("content-length", str(len(body)))])
                h2c.send_data(event.stream_id, body, end_stream=True)
        conn.sendall(h2c.data_to_send())


def read_head(conn: ssl.SSLSocket, pending: bytes) -> tuple[bytes, bytes] | None:
    while b"\r\n\r\n" not in pending:
        chunk = conn.recv(65536)
        if not chunk:
            return None
        pending += chunk
    head, _, rest = pending.partition(b"\r\n\r\n")
    return head, rest


def serve_h1(conn: ssl.SSLSocket, emit, router: Router, name: str) -> None:
    pending, seq = b"", 0
    while True:
        got = read_head(conn, pending)
        if got is None:
            return
        head, pending = got
        lines = head.decode("latin-1").split("\r\n")
        method, path, _ = lines[0].split(" ", 2)
        fields = [[n, v.strip()] for n, _, v in (line.partition(":") for line in lines[1:])]
        lower = {n.lower(): v for n, v in fields}
        length = int(lower.get("content-length", "0") or 0)
        while len(pending) < length:
            pending += conn.recv(65536)
        pending = pending[length:]
        seq += 1
        emit({"frame": "HTTP1", "seq": seq, "method": method, "path": path, "fields": fields})
        if lower.get("upgrade", "").lower() == "websocket":
            websocket(conn, lower)
            return
        request = {"proto": "http/1.1", "server": name, "method": method, "path": path,
                   "headers": [(n.lower(), v) for n, v in fields]}
        status, headers, body = router(request)
        reason = {200: "OK", 204: "No Content", 206: "Partial Content", 302: "Found",
                  303: "See Other", 404: "Not Found"}.get(status, "OK")
        out = [f"HTTP/1.1 {status} {reason}", *(f"{n}: {v}" for n, v in headers),
               f"Content-Length: {len(body)}"]
        conn.sendall("\r\n".join(out).encode("latin-1") + b"\r\n\r\n" + body)
        if lower.get("connection", "").lower() == "close":
            return


def websocket(conn: ssl.SSLSocket, lower: dict[str, str]) -> None:
    accept = base64.b64encode(hashlib.sha1(
        lower["sec-websocket-key"].encode() + WS_GUID).digest()).decode()
    conn.sendall(("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n"
                  f"Connection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n").encode())
    conn.sendall(b"\x81\x02hi")
    conn.settimeout(5)
    try:
        # Answer the client's close frame (opcode 8), or give up after 5 s.
        while (chunk := conn.recv(4096)) and chunk[0] & 0x0F != 8:
            pass
        conn.sendall(b"\x88\x02\x03\xe8")
    except (OSError, TimeoutError):
        pass
