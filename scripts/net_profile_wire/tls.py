"""Raw TLS ClientHello parser and JA4 (FoxIO spec, TCP variant).

Reads the ClientHello from the kernel buffer with MSG_PEEK, so the TLS
library that serves the connection afterwards sees the untouched bytes.
"""

from __future__ import annotations

import hashlib
import socket
import struct
import time

# Extensions with a parsed view; the rest are recorded as (type, length).
EXT_NAMES = {
    0: "server_name", 5: "status_request", 10: "supported_groups",
    11: "ec_point_formats", 13: "signature_algorithms", 16: "alpn",
    18: "signed_certificate_timestamp", 21: "padding",
    23: "extended_master_secret", 27: "compress_certificate",
    28: "record_size_limit", 34: "delegated_credentials", 35: "session_ticket",
    41: "pre_shared_key", 43: "supported_versions", 45: "psk_key_exchange_modes",
    51: "key_share", 17513: "alps_old", 17613: "alps",
    51764: "trust_anchors", 65037: "encrypted_client_hello",
    65281: "renegotiation_info",
}


def is_grease(value: int) -> bool:
    return (value & 0x0F0F) == 0x0A0A and (value >> 8) == (value & 0xFF)


def peek_client_hello(sock: socket.socket, deadline_s: float = 5.0) -> bytes:
    """Return the ClientHello handshake message (type..end) without consuming it."""
    sock.settimeout(deadline_s)
    end = time.monotonic() + deadline_s
    while True:
        data = sock.recv(65536, socket.MSG_PEEK)
        if not data:
            raise ConnectionError("closed before ClientHello")
        handshake = _handshake_from_records(data)
        if handshake is not None:
            return handshake
        if time.monotonic() > end:
            raise TimeoutError("incomplete ClientHello")
        # A peek of a partial record returns at once; poll until it grows.
        time.sleep(0.01)


def _handshake_from_records(data: bytes) -> bytes | None:
    body = b""
    offset = 0
    while offset + 5 <= len(data):
        content_type, _version, length = struct.unpack_from("!BHH", data, offset)
        if content_type != 22:
            raise ValueError(f"not a TLS handshake record: {content_type}")
        if offset + 5 + length > len(data):
            return None
        body += data[offset + 5: offset + 5 + length]
        offset += 5 + length
        if len(body) >= 4:
            total = 4 + int.from_bytes(body[1:4], "big")
            if len(body) >= total:
                return body[:total]
    return None


def _u16_list(raw: bytes, prefix: int = 2) -> list[int]:
    n = int.from_bytes(raw[:prefix], "big")
    return [int.from_bytes(raw[prefix + i: prefix + i + 2], "big") for i in range(0, n, 2)]


def _protocols(raw: bytes) -> list[str]:
    out, i, end = [], 2, 2 + int.from_bytes(raw[:2], "big")
    while i < end:
        n = raw[i]
        out.append(raw[i + 1: i + 1 + n].decode("latin-1"))
        i += 1 + n
    return out


def parse_client_hello(hs: bytes) -> dict:
    if hs[0] != 1:
        raise ValueError("not a ClientHello")
    p = 4
    legacy_version = int.from_bytes(hs[p:p + 2], "big"); p += 2 + 32
    sid_len = hs[p]; p += 1 + sid_len
    clen = int.from_bytes(hs[p:p + 2], "big"); p += 2
    ciphers = [int.from_bytes(hs[p + i:p + i + 2], "big") for i in range(0, clen, 2)]
    p += clen
    comp_len = hs[p]; p += 1 + comp_len
    ext_end = p + 2 + int.from_bytes(hs[p:p + 2], "big"); p += 2
    hello: dict = {
        "handshake_length": len(hs) - 4, "legacy_version": legacy_version,
        "session_id_length": sid_len, "ciphers": ciphers, "extensions": [],
    }
    while p < ext_end:
        etype, elen = struct.unpack_from("!HH", hs, p)
        raw = hs[p + 4: p + 4 + elen]
        p += 4 + elen
        hello["extensions"].append([etype, elen])
        _parse_extension(hello, etype, raw)
    return hello


def _parse_extension(h: dict, etype: int, raw: bytes) -> None:
    if etype == 0 and raw:
        n = int.from_bytes(raw[3:5], "big")
        h["server_name"] = raw[5:5 + n].decode("latin-1")
    elif etype == 10:
        h["supported_groups"] = _u16_list(raw)
    elif etype == 11:
        h["ec_point_formats"] = list(raw[1:1 + raw[0]])
    elif etype == 13:
        h["signature_algorithms"] = _u16_list(raw)
    elif etype == 16:
        h["alpn"] = _protocols(raw)
    elif etype in (17513, 17613):
        h["alps"] = {"codepoint": etype, "protocols": _protocols(raw)}
    elif etype == 27:
        h["cert_compression"] = _u16_list(raw, prefix=1)
    elif etype == 43:
        h["supported_versions"] = _u16_list(raw, prefix=1)
    elif etype == 45:
        h["psk_modes"] = list(raw[1:1 + raw[0]])
    elif etype == 51:
        shares, i, end = [], 2, 2 + int.from_bytes(raw[:2], "big")
        while i < end:
            group, n = struct.unpack_from("!HH", raw, i)
            shares.append([group, n])
            i += 4 + n
        h["key_shares"] = shares
    elif etype == 65037 and raw and raw[0] == 0:
        kdf, aead = struct.unpack_from("!HH", raw, 1)
        enc_len = int.from_bytes(raw[6:8], "big")
        payload_len = int.from_bytes(raw[8 + enc_len:10 + enc_len], "big")
        h["ech"] = {"kdf": kdf, "aead": aead, "enc_length": enc_len,
                    "payload_length": payload_len}
    elif etype == 28:
        h["record_size_limit"] = int.from_bytes(raw, "big")
    elif etype == 34:
        h["delegated_credentials"] = _u16_list(raw)


def _hash12(text: str) -> str:
    return hashlib.sha256(text.encode()).hexdigest()[:12] if text else "000000000000"


def ja4(h: dict, raw: bool = False) -> str:
    versions = [v for v in h.get("supported_versions", []) if not is_grease(v)]
    top = max(versions) if versions else h["legacy_version"]
    version = {0x0304: "13", 0x0303: "12", 0x0302: "11", 0x0301: "10"}.get(top, "00")
    ciphers = sorted(c for c in h["ciphers"] if not is_grease(c))
    exts = [e for e, _ in h["extensions"] if not is_grease(e)]
    alpn = (h.get("alpn") or [""])[0]
    alpn_tag = f"{alpn[0]}{alpn[-1]}" if alpn else "00"
    head = (f"t{version}{'d' if 'server_name' in h else 'i'}"
            f"{min(len(ciphers), 99):02d}{min(len(exts), 99):02d}{alpn_tag}")
    cipher_text = ",".join(f"{c:04x}" for c in ciphers)
    ext_text = ",".join(f"{e:04x}" for e in sorted(e for e in exts if e not in (0, 16)))
    sig_text = ",".join(f"{s:04x}" for s in h.get("signature_algorithms", [])
                        if not is_grease(s))
    tail = f"{ext_text}_{sig_text}" if sig_text else ext_text
    if raw:
        return f"{head}_{cipher_text}_{tail}"
    return f"{head}_{_hash12(cipher_text)}_{_hash12(tail)}"


def summary(h: dict) -> dict:
    """GREASE-normalized view used for comparisons (GREASE -> "G")."""
    def norm(values):
        return ["G" if is_grease(v) else v for v in values]
    exts = [e for e, _ in h["extensions"]]
    return {
        "ja4": ja4(h), "ja4_r": ja4(h, raw=True),
        "ciphers": norm(h["ciphers"]),
        "extensions_sorted": sorted(str(e) for e in norm(exts)),
        "supported_groups": norm(h.get("supported_groups", [])),
        "key_shares": [["G" if is_grease(g) else g, n] for g, n in h.get("key_shares", [])],
        "signature_algorithms": norm(h.get("signature_algorithms", [])),
        "supported_versions": norm(h.get("supported_versions", [])),
        "alpn": h.get("alpn"), "alps": h.get("alps"),
        "cert_compression": h.get("cert_compression"),
        "psk_modes": h.get("psk_modes"), "ec_point_formats": h.get("ec_point_formats"),
        "ech": h.get("ech"), "record_size_limit": h.get("record_size_limit"),
        "grease_extension_lengths": [n for e, n in h["extensions"] if is_grease(e)],
        "padding_length": next((n for e, n in h["extensions"] if e == 21), None),
        "session_id_length": h["session_id_length"],
    }
