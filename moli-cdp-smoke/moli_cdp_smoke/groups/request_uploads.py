"""Compare the bytes exposed to CDP and Playwright with what the HTTP fixture received."""

from __future__ import annotations

import asyncio
import base64
import hashlib
import json
from typing import Any, Coroutine, NamedTuple
from urllib.parse import urlencode

from . import SmokeState
from ..assertions import SmokeError, assert_equal, wait_until
from ..diagnostics import new_cdp_session
from ..helpers import attach_cdp_event_collector, observe_worker_network


BINARY = bytes([0, 255, 128, 0, 65])
ARRAY = f"new Uint8Array({list(BINARY)})"


def _entries(request: dict[str, Any]) -> bytes:
    # CDP permits multiple entries, each independently base64 encoded.
    entries = request.get("postDataEntries")
    if not entries:
        raise SmokeError(f"missing postDataEntries for {request['url']}")
    return b"".join(base64.b64decode(entry["bytes"], validate=True) for entry in entries)


def _hidden(request: dict[str, Any]) -> None:
    assert_equal(request.get("hasPostData"), True, f"{request['url']} body present")
    for key in ("postData", "postDataEntries"):
        assert_equal(key in request, False, f"{request['url']} omit {key}")


def _check_wire(response: dict[str, Any], body: bytes, label: str, method: str = "POST") -> None:
    assert_equal(response, {
        "method": method, "size": len(body), "sha256": hashlib.sha256(body).hexdigest(),
    }, f"{label} HTTP request")


async def _network(
    events: list[dict[str, Any]], url: str, *,
    session: str | None = None, request_id: str | None = None, document_url: str | None = None,
) -> dict[str, Any]:
    def matching() -> list[dict[str, Any]]:
        return [
            event["params"] for event in events
            if event["method"] == "Network.requestWillBeSent" and event["params"]["request"]["url"] == url
            and (session is None or event.get("sessionId") == session)
            and (request_id is None or event["params"]["requestId"] == request_id)
            and (document_url is None or event["params"]["documentURL"] == document_url)
        ]

    await wait_until(lambda: bool(matching()), f"Network.requestWillBeSent {url}")
    matches = matching()
    assert_equal(len(matches), 1, f"{url} request count")
    return matches[0]


class _Hop(NamedTuple):
    network: dict[str, Any]
    paused: dict[str, Any]


async def _intercept(
    state: SmokeState,
    operation: Coroutine[Any, Any, Any],
    *urls: str,
    replacement: bytes | None = None,
) -> tuple[Any, list[_Hop]]:
    """Continue a request and its redirects, correlating each pause with the same Network hop."""
    pauses: asyncio.Queue[dict[str, Any]] = asyncio.Queue()
    state.cdp.on("Fetch.requestPaused", pauses.put_nowait)
    observed = []
    try:
        async with asyncio.timeout(15), asyncio.TaskGroup() as tasks:
            result = tasks.create_task(operation)
            for index, url in enumerate(urls):
                pause = await pauses.get()
                assert_equal(pause["request"]["url"], url, "Fetch pause URL")
                observed.append(pause)
                params = {"requestId": pause["requestId"]}
                if index == 0 and replacement is not None:
                    params["postData"] = base64.b64encode(replacement).decode("ascii")
                await state.cdp.send("Fetch.continueRequest", params)
    finally:
        state.cdp.remove_listener("Fetch.requestPaused", pauses.put_nowait)
    hops = []
    for url, pause in zip(urls, observed, strict=True):
        network = await _network(state.subresource_events, url)
        assert_equal(pause.get("networkId"), network["requestId"], f"{url} Network/Fetch request ID")
        hops.append(_Hop(network, pause["request"]))
    return result.result(), hops


async def _playwright(state: SmokeState) -> None:
    page = state.page
    url = state.fixture + "/api-upload?json"
    payload = {"message": "你好 🌍", "count": 42}
    text = json.dumps(payload, ensure_ascii=False)
    async with page.expect_request(url) as sent:
        response = await page.evaluate("""([url, body]) => fetch(url, {
          method: 'POST', body, headers: {'Content-Type': 'application/json'}
        }).then(r => r.json())""", [url, text])
    request = await sent.value
    assert_equal(request.post_data_json, payload, "Playwright JSON")
    assert_equal(request.post_data, text, "Playwright text")
    assert_equal(request.post_data_buffer, text.encode(), "Playwright UTF-8 bytes")
    _check_wire(response, text.encode(), "Playwright JSON")
    state.record("upload_playwright_json")

    # Playwright #22753 and Moli #2989. Cross the former 4 MiB cutoff as well.
    url = state.fixture + "/api-upload?large"
    size = 4 * 1024 * 1024 + 1
    routed = []

    async def intercept(route: Any) -> None:
        routed.append(route.request)
        await route.continue_()

    await page.route(url, intercept)
    try:
        response = await page.evaluate("""([url, n]) => fetch(url, {
          method: 'POST', body: '0'.repeat(n - 1) + '!'
        }).then(r => r.json())""", [url, size])
    finally:
        await page.unroute(url, intercept)
    assert_equal(len(routed), 1, "Playwright large POST route")
    expected = b"0" * (size - 1) + b"!"
    _check_wire(response, expected, "large POST")
    assert_equal(routed[0].post_data_buffer == expected, True, "Playwright large routed bytes")
    assert_equal(routed[0].post_data == expected.decode(), True, "Playwright large routed text")
    network = await _network(state.subresource_events, url)
    assert_equal(_entries(network["request"]) == expected, True, "Network large POST bytes")
    state.record("upload_playwright_over_four_mib", {"bytes": size})


async def _sources(state: SmokeState) -> None:
    for name, body, hidden in (
        ("bytes", ARRAY, False),
        ("blob", f"new Blob([{ARRAY}])", True),
        ("file", f"new File([{ARRAY}], 'raw.bin')", True),
        ("clone", f"new Blob([{ARRAY}])", True),
        ("multipart_header", ARRAY, False),
        ("text_form", "form", False),
        ("file_form", "form", True),
    ):
        url = state.fixture + "/api-upload?" + name
        operation = state.page.evaluate(f"""async ([url, kind]) => {{
          const form = new FormData();
          form.append('text', '你好');
          if (kind === 'file_form') form.append('file', new Blob([{ARRAY}]), 'raw.bin');
          const init = {{method: 'POST', body: {body}}};
          if (kind === 'multipart_header') init.headers = {{'Content-Type': 'multipart/form-data; boundary=b'}};
          const response = kind === 'clone' ? await fetch(new Request(url, init).clone()) : await fetch(url, init);
          return response.json();
        }}""", [url, name])
        response, (hop,) = await _intercept(state, operation, url)
        wire = _entries(hop.paused)
        _check_wire(response, wire, name)
        if name in ("text_form", "file_form"):
            assert_equal("你好".encode() in wire, True, f"{name} text part")
            assert_equal(BINARY in wire, hidden, f"{name} binary part")
        else:
            assert_equal(wire, BINARY, f"{name} Fetch upload")
        network = hop.network["request"]
        if hidden:
            _hidden(network)
        else:
            assert_equal(_entries(network), wire, f"{name} Network upload")
        state.record("upload_" + name)


async def _session_limits(state: SmokeState) -> None:
    # Four bytes in UTF-8, two characters. Only the first session changes its limit.
    text = "你a"
    body = text.encode()
    other = await new_cdp_session(state.context, state.page)
    try:
        await other.send("Network.enable", {"maxPostDataSize": 4})
        with attach_cdp_event_collector(other, ["Network.requestWillBeSent"]) as events:
            for name, limit in (("exact", 4), ("below", 3), ("zero", 0), ("limited", 1), ("reset", None)):
                await state.cdp.send("Network.enable", {} if limit is None else {"maxPostDataSize": limit})
                url = state.fixture + "/api-upload?limit-" + name
                operation = state.page.evaluate(
                    "([url, body]) => fetch(url, {method:'POST', body}).then(r => r.json())", [url, text],
                )
                response, (hop,) = await _intercept(state, operation, url)
                _check_wire(response, body, name)
                assert_equal(_entries(hop.paused), body, f"{name} independent Fetch")
                event = hop.network
                second = await _network(events, url)
                assert_equal(_entries(second["request"]), body, f"{name} other session")
                request = event["request"]
                if limit and limit < len(body):
                    _hidden(request)
                    explicit = await state.cdp.send("Network.getRequestPostData", {"requestId": event["requestId"]})
                    assert_equal(explicit["postData"], text, f"{name} explicit read")
                else:
                    assert_equal(_entries(request), body, f"{name} first session bytes")
                    assert_equal(request["postData"], text, f"{name} first session text")
                state.record("upload_limit_" + name)
    finally:
        await other.detach()


async def _concurrent(state: SmokeState) -> None:
    # Same URL, different bodies. Resume in reverse order to catch accidental pairing by order.
    url = state.fixture + "/api-upload?concurrent"
    bodies = {"Fetch": BINARY, "XHR": BINARY[::-1]}
    with attach_cdp_event_collector(state.cdp, ["Fetch.requestPaused"]) as pauses:
        async with asyncio.timeout(15), asyncio.TaskGroup() as tasks:
            result = tasks.create_task(state.page.evaluate("""([url, bytes]) => Promise.all([
              fetch(url, {method: 'POST', body: new Uint8Array(bytes)}).then(r => r.json()),
              new Promise((resolve, reject) => {
                const xhr = new XMLHttpRequest();
                xhr.open('POST', url);
                xhr.responseType = 'json';
                xhr.onload = () => resolve(xhr.response);
                xhr.onerror = () => reject(new Error('XHR upload failed'));
                xhr.send(new Uint8Array(bytes).reverse());
              })
            ])""", [url, list(BINARY)]))
            await wait_until(lambda: len(pauses) == 2, "concurrent upload pauses")
            for pause in reversed(pauses):
                await state.cdp.send("Fetch.continueRequest", {"requestId": pause["params"]["requestId"]})
    # Fetch.requestPaused labels both requests XHR. Only Network distinguishes them.
    assert_equal(len({p["params"]["networkId"] for p in pauses}), 2, "distinct Network IDs")
    observed = {}
    for pause in pauses:
        params = pause["params"]
        event = await _network(state.subresource_events, url, request_id=params["networkId"])
        kind = event["type"]
        observed[kind] = _entries(event["request"])
        assert_equal(_entries(params["request"]), observed[kind], f"concurrent {kind} Fetch/Network bytes")
    assert_equal(observed, bodies, "concurrent upload bodies")
    fetch, xhr = result.result()
    _check_wire(fetch, bodies["Fetch"], "concurrent Fetch")
    _check_wire(xhr, bodies["XHR"], "concurrent XHR")
    state.record("upload_concurrent_fetch_xhr")


async def _redirects(state: SmokeState) -> None:
    for status in (302, 303, 307, 308):
        target = state.fixture + "/api-upload?redirect-" + str(status)
        source = state.fixture + "/fetch-headers/redirect?" + urlencode({"status": status, "to": target})
        operation = state.page.evaluate(
            f"url => fetch(url, {{method:'POST', body:{ARRAY}}}).then(r => r.json())", source,
        )
        response, (first, last) = await _intercept(state, operation, source, target)
        assert_equal(last.network["redirectResponse"]["status"], status, "redirect status")
        for request in (first.paused, first.network["request"]):
            assert_equal(request["method"], "POST", "original method")
            assert_equal(_entries(request), BINARY, "original POST")
        for request in (last.paused, last.network["request"]):
            if status in (307, 308):
                assert_equal(request["method"], "POST", "preserved method")
                assert_equal(_entries(request), BINARY, "preserved POST")
            else:
                assert_equal(request["method"], "GET", "rewritten method")
                assert_equal(request.get("hasPostData", False), False, "GET has no upload")
                assert_equal("postData" in request or "postDataEntries" in request, False, "GET upload fields")
        if status in (307, 308):
            _check_wire(response, BINARY, target)
        else:
            _check_wire(response, b"", target, "GET")
        state.record(f"upload_redirect_{status}")


async def _replacement(state: SmokeState) -> None:
    url = state.fixture + "/api-upload?replacement"
    operation = state.page.evaluate(
        f"url => fetch(url, {{method:'POST', body:new Blob([{ARRAY}])}}).then(r => r.json())", url,
    )
    replacement = b"\x00replaced\xff"
    response, (hop,) = await _intercept(state, operation, url, replacement=replacement)
    _hidden(hop.network["request"])
    assert_equal(_entries(hop.paused), BINARY, "original Blob before override")
    _check_wire(response, replacement, "Fetch.continueRequest override")
    state.record("upload_replace_blob")


async def _beacons(state: SmokeState) -> None:
    for name, source in (("bytes", ARRAY), ("blob", f"new Blob([{ARRAY}])")):
        path = "/api-upload?beacon-" + name
        url = state.fixture + path
        operation = state.page.evaluate(f"url => navigator.sendBeacon(url, {source})", url)
        queued, (hop,) = await _intercept(state, operation, url)
        assert_equal(queued, True, "sendBeacon queued")
        assert_equal(_entries(hop.paused), BINARY, "beacon Fetch bytes")
        request = hop.network["request"]
        assert_equal(request["initialPriority"], "VeryLow", f"{name} Beacon priority")
        if name == "blob":
            _hidden(request)
        else:
            assert_equal(_entries(request), BINARY, "beacon Network bytes")
        await wait_until(lambda: state.fixture_server.request_count(path) == 1, f"{name} Beacon delivery")
        state.record("upload_beacon_" + name)


async def _iframe_form(state: SmokeState) -> None:
    url = state.fixture + "/api-upload?frame"
    operation = state.page.evaluate("""([url, bytes]) => {
      const frame = document.createElement('iframe');
      frame.name = 'uploadTarget';
      document.body.append(frame);
      const form = document.createElement('form');
      form.method = 'POST';
      form.enctype = 'multipart/form-data';
      form.action = url;
      form.target = frame.name;
      const file = document.createElement('input');
      file.type = 'file';
      file.name = 'attachment';
      const transfer = new DataTransfer();
      transfer.items.add(new File([new Uint8Array(bytes)], 'raw.bin'));
      file.files = transfer.files;
      form.append(file);
      document.body.append(form);
      form.submit();
    }""", [url, list(BINARY)])
    async with state.page.expect_response(url) as received:
        _, (hop,) = await _intercept(state, operation, url)
    assert_equal(hop.network["type"], "Document", "iframe form navigation")
    _hidden(hop.network["request"])
    body = _entries(hop.paused)
    assert_equal(BINARY in body, True, "iframe file part")
    response = await received.value
    _check_wire(await response.json(), body, "iframe multipart")
    state.record("upload_iframe_file_form")


async def _blocked(state: SmokeState) -> None:
    await state.cdp.send("Network.setBlockedURLs", {"urls": ["*/api-upload?blocked-*"]})
    try:
        for name, body in (("bytes", ARRAY), ("blob", f"new Blob([{ARRAY}])")):
            path = "/api-upload?blocked-" + name
            url = state.fixture + path
            result = await state.page.evaluate(
                f"""url => fetch(url, {{method:'POST', body:{body}}}).then(
                  () => 'resolved', error => error.name)""", url,
            )
            assert_equal(result, "TypeError", f"blocked {name} rejection")
            event = await _network(state.subresource_events, url)
            await wait_until(lambda: any(
                e["method"] == "Network.loadingFailed" and e["params"]["requestId"] == event["requestId"]
                for e in state.subresource_events
            ), f"blocked {name} Network.loadingFailed")
            assert_equal(state.fixture_server.request_count(path), 0, "blocked upload never dispatched")
            if name == "bytes":
                assert_equal(_entries(event["request"]), BINARY, "blocked POST")
            else:
                _hidden(event["request"])
            state.record("upload_blocked_" + name)
    finally:
        await state.cdp.send("Network.setBlockedURLs", {"urls": []})


async def _workers(state: SmokeState) -> None:
    events = []
    async with asyncio.timeout(15), observe_worker_network(state, events) as ready:
        worker = await state.page.evaluate_handle("() => new Worker('/worker.js')")
        try:
            # Playwright can resume the worker before our own session has enabled Network.
            session = await ready.get()
            for kind in ("fetch", "xhr"):
                url = state.fixture + "/api-upload?worker-" + kind
                result = await worker.evaluate("""(worker, data) => new Promise((resolve, reject) => {
                    worker.onmessage = e => resolve(e.data);
                    worker.onerror = e => reject(new Error(e.message));
                    worker.postMessage(data);
                })""", {"kind": kind, "url": url, "bytes": list(BINARY)})
                assert_equal(result.get("status"), 200, f"worker {kind} response")
                _check_wire(json.loads(result["text"]), BINARY, f"worker {kind}")
                event = await _network(events, url, session=session)
                assert_equal(_entries(event["request"]), BINARY, f"worker {kind} bytes")
                state.record("upload_worker_" + kind)
        finally:
            await worker.evaluate("worker => worker.terminate()")
            await worker.dispose()


async def _service_worker(state: SmokeState) -> None:
    await state.page.goto(state.fixture + "/fetch-dispatch/page", wait_until="load")
    events = []
    async with asyncio.timeout(15), observe_worker_network(state, events, target_type="service_worker") as ready:
        await state.page.evaluate("""async () => {
          await navigator.serviceWorker.register('/fetch-dispatch/sw.js');
          await navigator.serviceWorker.ready;
        }""")
        session = await ready.get()
        await wait_until(lambda: state.page.evaluate("!!navigator.serviceWorker.controller"), "SW control")
        for name, body in (("bytes", ARRAY), ("blob", f"new Blob([{ARRAY}])")):
            path = "/api-upload?forward-" + name
            url = state.fixture + path
            response = await state.page.evaluate(
                f"url => fetch(url, {{method:'POST', body:{body}}}).then(r => r.json())", url,
            )
            _check_wire(response, BINARY, f"forwarded {name}")
            assert_equal(state.fixture_server.request_count(path), 1, "one forwarded upload")
            page = await _network(state.subresource_events, url)
            # The SW target can also report the page's incoming fetch event.
            # The outgoing request originates in the worker script.
            worker = await _network(events, url, session=session, document_url=state.fixture + "/fetch-dispatch/sw.js")
            for event in (page, worker):
                if name == "blob":
                    _hidden(event["request"])
                else:
                    assert_equal(_entries(event["request"]), BINARY, "forwarded bytes")
            state.record("upload_service_worker_" + name)


async def run_request_uploads_group(state: SmokeState) -> None:
    await state.page.goto(state.fixture + "/plain", wait_until="load", timeout=10_000)
    await _playwright(state)
    await state.cdp.send("Fetch.enable", {"patterns": [
        {"urlPattern": state.fixture + "/api-upload*"},
        {"urlPattern": state.fixture + "/fetch-headers/redirect*"},
    ]})
    try:
        await _sources(state)
        await _session_limits(state)
        await _concurrent(state)
        await _replacement(state)
        await _redirects(state)
        await _beacons(state)
        await _iframe_form(state)
    finally:
        await state.cdp.send("Fetch.disable")
    await _blocked(state)
    await _workers(state)
    await _service_worker(state)
