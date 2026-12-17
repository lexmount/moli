"""Turn a raw JSONL capture into a per-request-class view, and compare views."""

from __future__ import annotations

import json
import re
from pathlib import Path

CLASSES = {
    ("GET", "/"): "navigation GET",
    ("POST", "/form"): "navigation POST (form)",
    ("GET", "/landing"): "navigation redirect follow-up (303)",
    ("GET", "/frame.html"): "iframe",
    ("GET", "/frame-redirect"): "iframe redirect (302)",
    ("GET", "/frame-final"): "iframe redirect follow-up",
    ("GET", "/style.css"): "stylesheet",
    ("GET", "/script.js"): "script (parser-blocking)",
    ("GET", "/img.png"): "image",
    ("GET", "/font.woff2"): "font",
    ("GET", "/video.mp4"): "video (range)",
    ("GET", "/fetch-get"): "fetch GET same-origin, custom header, cookie",
    ("POST", "/fetch-post"): "fetch POST JSON same-origin",
    ("GET", "/cors-simple"): "fetch GET cross-origin (simple)",
    ("OPTIONS", "/cors-get"): "preflight OPTIONS (GET + custom header)",
    ("GET", "/cors-get"): "fetch GET cross-origin, custom header",
    ("OPTIONS", "/cors-post"): "preflight OPTIONS (POST JSON)",
    ("POST", "/cors-post"): "fetch POST JSON cross-origin, credentials",
    ("GET", "/xhr"): "XMLHttpRequest GET",
    ("GET", "/omit"): "fetch credentials:'omit'",
    ("GET", "/redir"): "fetch redirect (302)",
    ("GET", "/redir-final"): "fetch redirect follow-up",
    ("GET", "/sse"): "EventSource",
    ("GET", "/ws"): "WebSocket handshake (wss, h1)",
}
# Values compared verbatim (ports normalized). Identity-derived values
# (user-agent, sec-ch-ua*) differ by build and are compared by presence only.
VALUE_KEYS = (
    "accept", "accept-encoding", "accept-language", "priority", "sec-fetch-site",
    "sec-fetch-mode", "sec-fetch-dest", "sec-fetch-user", "sec-fetch-storage-access",
    "upgrade-insecure-requests", "origin", "content-type", "referer", "cookie",
    "cache-control", "pragma", "range", "connection", "upgrade", "sec-websocket-version",
    "sec-websocket-extensions", "x-custom", "access-control-request-method",
    "access-control-request-headers", "content-length",
)


def load(path: Path) -> list[dict]:
    return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]


def normalize(raw: list[dict], ports: dict[str, int]) -> dict:
    def ports_out(text: str) -> str:
        for name, port in ports.items():
            text = text.replace(f":{port}", f":{{{name}}}")
        return text

    conns: dict[int, dict] = {}
    requests: dict[str, dict] = {}
    proxy: list[dict] = []
    for rec in raw:
        if rec.get("event") == "connection":
            conns[rec["conn"]] = {"server": rec["server"], "alpn": rec["alpn"],
                                  "tls_version": rec["tls_version"], "tls": rec["summary"],
                                  "h2": {"settings": None, "window_update": None,
                                         "priority_frames": []}, "streams": {}}
        elif rec.get("event") == "proxy":
            # Only the scenario's own tunnels; browser background requests
            # also reach the proxy (which sends them nowhere but loopback).
            target = rec.get("host") or rec.get("request_line", "")
            if "localhost" not in target:
                continue
            view = {k: v for k, v in rec.items() if k not in ("t", "conn")}
            if "port" in view:
                view["port"] = ports_out(f":{view['port']}")[1:]
            if "fields" in view:
                view["fields"] = [[n, ports_out(v)] for n, v in view["fields"]]
            proxy.append({k: (ports_out(v) if isinstance(v, str) else v)
                          for k, v in view.items()})
        elif rec.get("frame") and rec.get("conn") in conns:
            _frame(conns[rec["conn"]], rec, requests, ports_out)
    page = next((c for c in conns.values() if "navigation GET" in c["streams"].values()), None)
    ws = next((c for c in conns.values() if "WebSocket handshake (wss, h1)"
               in c["streams"].values()), None)
    return {
        "requests": requests, "proxy": proxy,
        "page_connection": _conn_view(page), "websocket_connection": _conn_view(ws),
        "connections": len(conns),
    }


def _conn_view(conn: dict | None) -> dict | None:
    if conn is None:
        return None
    return {"alpn": conn["alpn"], "tls_version": conn["tls_version"], "tls": conn["tls"],
            "h2": conn["h2"] if conn["alpn"] == "h2" else None}


def _frame(conn: dict, rec: dict, requests: dict, ports_out) -> None:
    kind = rec["frame"]
    if kind == "SETTINGS" and conn["h2"]["settings"] is None:
        conn["h2"]["settings"] = rec["settings"]
    elif kind == "WINDOW_UPDATE" and rec["stream"] == 0 and conn["h2"]["window_update"] is None:
        conn["h2"]["window_update"] = rec["increment"]
    elif kind == "PRIORITY":
        conn["h2"]["priority_frames"].append([rec["stream"], rec["priority"]])
    elif kind in ("HEADERS", "HTTP1"):
        fields = rec["fields"]
        if kind == "HEADERS":
            pseudo = {k: v for k, v in fields if k.startswith(":")}
            method, path = pseudo.get(":method"), pseudo.get(":path", "")
        else:
            method, path = rec["method"], rec["path"]
        key = (method, path.split("?")[0])
        name = CLASSES.get(key, f"{key[0]} {key[1]}")
        conn["streams"][rec["stream"] if kind == "HEADERS" else -rec["seq"]] = name
        if name in requests:
            return  # first occurrence only (EventSource retries, reloads)
        pri = rec.get("priority")
        if pri is not None:
            dep = pri["depends_on"]
            pri = {**pri, "depends_on": 0 if dep == 0 else conn["streams"].get(dep, dep)}
        lower = {}
        for k, v in fields:
            lower.setdefault(k.lower(), v)
        requests[name] = {
            "proto": "h2" if kind == "HEADERS" else "http/1.1",
            "pseudo_order": [k for k, _ in fields if k.startswith(":")],
            "header_names": [k for k, _ in fields if not k.startswith(":")],
            "values": {k: ports_out(lower[k]) for k in VALUE_KEYS if k in lower},
            "h2_flags": rec.get("flags"), "h2_priority": pri,
        }


def diff_request(chrome: dict, moli: dict | None) -> list[str]:
    if moli is None:
        return ["not requested"]
    out = []
    c_names = [n.lower() for n in chrome["header_names"]]
    m_names = [n.lower() for n in moli["header_names"]]
    if chrome["proto"] == "http/1.1" and moli["proto"] == "http/1.1":
        c_names, m_names = chrome["header_names"], moli["header_names"]
    if c_names != m_names:
        missing = [n for n in c_names if n not in m_names]
        extra = [n for n in m_names if n not in c_names]
        common_c = [n for n in c_names if n in m_names]
        common_m = [n for n in m_names if n in c_names]
        out.append("order" + ("" if common_c == common_m else " differs")
                   + (f"; missing {missing}" if missing else "")
                   + (f"; extra {extra}" if extra else ""))
    if chrome["pseudo_order"] != moli["pseudo_order"]:
        out.append(f"pseudo {''.join(p[1] for p in moli['pseudo_order'])}")
    for key in sorted(set(chrome["values"]) | set(moli["values"])):
        c, m = chrome["values"].get(key), moli["values"].get(key)
        if c != m and key != "content-length":
            out.append(f"{key}: {m!r} (chrome {c!r})")
    if chrome["h2_priority"] != moli["h2_priority"] and moli["proto"] == "h2":
        out.append(f"h2 priority {_pri(moli['h2_priority'])} (chrome {_pri(chrome['h2_priority'])})")
    return out


def _pri(p: dict | None) -> str:
    if p is None:
        return "none"
    return f"w{p['weight']}/dep {p['depends_on']}{'/excl' if p['exclusive'] else ''}"


def tls_diff(chrome: dict | None, moli: dict | None) -> list[str]:
    if not chrome or not moli:
        return ["no connection"]
    out = []
    for key in sorted(set(chrome["tls"]) | set(moli["tls"])):
        c, m = chrome["tls"].get(key), moli["tls"].get(key)
        if c != m and key != "ja4_r":
            out.append(f"{key}: {json.dumps(m)} (chrome {json.dumps(c)})")
    if chrome.get("h2") and moli.get("h2"):
        for key in ("settings", "window_update"):
            if chrome["h2"][key] != moli["h2"][key]:
                out.append(f"h2 {key}: {moli['h2'][key]} (chrome {chrome['h2'][key]})")
    return out


def pretty(value) -> str:
    return re.sub(r"\s+", " ", json.dumps(value))
