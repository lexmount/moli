from __future__ import annotations

import asyncio
import base64
import math
from typing import Any
from urllib.parse import urlsplit

from playwright.async_api import async_playwright

from ..assertions import SmokeError, assert_equal, record
from ..diagnostics import new_cdp_session
from ..navigation import (
    command as _success, navigate as _navigate, receive_response as _response_for_id,
    wait_for_load as _wait_for_load,
)
from ..jpeg_image import jpeg_dimensions
from ..png_image import decode_png
from ..raw_cdp import RawCdpClient, connect_raw_cdp, discover_browser_version
from ..serve import start_moli_serve, stop_browser, wait_for_browser_endpoint


SCREENSHOT_UNSUPPORTED = (
    "Page.captureScreenshot is not supported: renderer layout is disabled; "
    "start Moli with --lazy or --realtime."
)
SCREENCAST_UNSUPPORTED = (
    "Page.startScreencast is not supported: renderer layout is disabled."
)


async def _open_target(
    client: RawCdpClient,
    fixture_url: str,
) -> tuple[str, str]:
    created, _, _ = await _success(
        client,
        "Target.createTarget",
        {"url": "about:blank"},
    )
    target_id = created.get("targetId")
    if not isinstance(target_id, str) or not target_id:
        raise SmokeError(f"Target.createTarget returned no targetId: {created!r}")

    try:
        attached, _, _ = await _success(
            client,
            "Target.attachToTarget",
            {"targetId": target_id, "flatten": True},
        )
        session_id = attached.get("sessionId")
        if not isinstance(session_id, str) or not session_id:
            raise SmokeError(f"Target.attachToTarget returned no sessionId: {attached!r}")

        await _success(client, "Page.enable", session_id=session_id)
        await _success(
            client,
            "Emulation.setDeviceMetricsOverride",
            {"width": 800, "height": 600, "deviceScaleFactor": 1, "mobile": False},
            session_id=session_id,
        )
        await _navigate(client, session_id, {"url": fixture_url})
        return target_id, session_id
    except BaseException as error:
        try:
            await _success(client, "Target.closeTarget", {"targetId": target_id})
        except Exception as cleanup_error:
            error.add_note(f"closing target={target_id} also failed: {cleanup_error!r}")
        raise


async def _capture(
    client: RawCdpClient,
    session_id: str,
    params: dict[str, Any] | None = None,
) -> tuple[bytes, dict[str, Any]]:
    message_id = await client.send(
        "Page.captureScreenshot",
        params
        or {
            "format": "png",
            "quality": 100,
            "fromSurface": True,
            "captureBeyondViewport": False,
        },
        session_id=session_id,
    )
    response, _ = await _response_for_id(client, message_id)
    assert_equal(response.get("id"), message_id, "captureScreenshot response id")
    assert_equal(
        response.get("sessionId"),
        session_id,
        "captureScreenshot response session route",
    )
    if "error" in response:
        raise SmokeError(f"Page.captureScreenshot failed: {response['error']!r}")
    data = response.get("result", {}).get("data")
    if not isinstance(data, str) or not data:
        raise SmokeError(f"Page.captureScreenshot returned no base64 data: {response!r}")
    try:
        return base64.b64decode(data, validate=True), response
    except ValueError as error:
        raise SmokeError("Page.captureScreenshot returned invalid base64") from error


async def _evaluate(client: RawCdpClient, session_id: str, expression: str) -> None:
    result, _, _ = await _success(
        client,
        "Runtime.evaluate",
        {"expression": expression, "returnByValue": True},
        session_id=session_id,
    )
    if result.get("exceptionDetails"):
        raise SmokeError(f"Runtime.evaluate mutation failed: {result!r}")


async def _run_capture_surface_matrix(
    client: RawCdpClient,
    session_id: str,
    results: list[dict[str, Any]],
) -> None:
    evaluation, _, _ = await _success(
        client,
        "Runtime.evaluate",
        {
            "expression": """
              (() => {
                const node = document.createElement('div');
                node.id = 'capture-surface-node';
                node.style.cssText = [
                  'display:block',
                  'width:80px',
                  'height:30px',
                  'margin-top:500px',
                  'background:rgb(0,255,0)',
                ].join(';');
                document.body.append(node);
                return node;
              })()
            """,
        },
        session_id=session_id,
    )
    remote = evaluation.get("result")
    object_id = remote.get("objectId") if isinstance(remote, dict) else None
    if not isinstance(object_id, str) or not object_id:
        raise SmokeError(f"capture node evaluation returned no objectId: {evaluation!r}")

    # Geometry commands intentionally read the most recently published layout
    # snapshot, which may predate the mutation above. A fresh screenshot is the
    # explicit render demand that publishes the new node before DevTools asks
    # for its box and converts that box into a page-coordinate clip.
    await _capture(client, session_id, {"format": "png"})

    box_result, _, _ = await _success(
        client,
        "DOM.getBoxModel",
        {"objectId": object_id},
        session_id=session_id,
    )
    model = box_result.get("model")
    border = model.get("border") if isinstance(model, dict) else None
    if not isinstance(border, list) or len(border) != 8:
        raise SmokeError(f"DOM.getBoxModel returned no border quad: {box_result!r}")
    xs = [float(value) for value in border[0::2]]
    ys = [float(value) for value in border[1::2]]
    viewport_x = min(xs)
    viewport_y = min(ys)
    width = max(xs) - viewport_x
    height = max(ys) - viewport_y

    metrics, _, _ = await _success(
        client,
        "Page.getLayoutMetrics",
        session_id=session_id,
    )
    layout_viewport = metrics.get("cssLayoutViewport") or metrics.get("layoutViewport")
    content_size = metrics.get("cssContentSize") or metrics.get("contentSize")
    if not isinstance(layout_viewport, dict) or not isinstance(content_size, dict):
        raise SmokeError(f"Page.getLayoutMetrics returned incomplete geometry: {metrics!r}")
    page_x = float(layout_viewport.get("pageX", 0))
    page_y = float(layout_viewport.get("pageY", 0))
    document_x = viewport_x + page_x
    document_y = viewport_y + page_y

    node_png, _ = await _capture(
        client,
        session_id,
        {
            "format": "png",
            "captureBeyondViewport": True,
            "optimizeForSpeed": True,
            "clip": {
                "x": document_x,
                "y": document_y,
                "width": width,
                "height": height,
                "scale": 1,
            },
        },
    )
    node = decode_png(node_png)
    assert_equal(
        (node.width, node.height),
        (math.ceil(width), math.ceil(height)),
        "DevTools node screenshot dimensions",
    )
    assert_equal(
        node.pixel(node.width // 2, node.height // 2),
        (0, 255, 0, 255),
        "DevTools node screenshot pixel",
    )

    full_png, _ = await _capture(
        client,
        session_id,
        {
            "format": "png",
            "captureBeyondViewport": True,
            "optimizeForSpeed": True,
        },
    )
    full = decode_png(full_png)
    expected_full = (
        math.ceil(float(content_size["width"])),
        math.ceil(float(content_size["height"])),
    )
    assert_equal(
        (full.width, full.height),
        expected_full,
        "full-page screenshot uses Page.getLayoutMetrics content extent",
    )
    assert_equal(
        full.pixel(math.floor(document_x + width / 2), math.floor(document_y + height / 2)),
        (0, 255, 0, 255),
        "full-page screenshot includes below-viewport node",
    )
    record(
        results,
        "layout_screenshot_capture_surfaces",
        {
            "node": [node.width, node.height],
            "full": [full.width, full.height],
            "realBoxModel": True,
            "realLayoutMetrics": True,
        },
    )


def _is_screencast_frame(
    message: dict[str, Any],
    session_id: str,
    generation: int,
) -> bool:
    return (
        message.get("sessionId") == session_id
        and message.get("method") == "Page.screencastFrame"
        and message.get("params", {}).get("sessionId") == generation
    )


async def _next_screencast_frame(
    client: RawCdpClient,
    session_id: str,
    generation: int,
    *,
    initial_messages: list[dict[str, Any]] | None = None,
    timeout: float = 5.0,
) -> dict[str, Any]:
    for message in initial_messages or []:
        if _is_screencast_frame(message, session_id, generation):
            return message
    deadline = asyncio.get_running_loop().time() + timeout
    while True:
        remaining = deadline - asyncio.get_running_loop().time()
        if remaining <= 0:
            raise SmokeError(
                f"timed out waiting for screencast generation {generation} frame"
            )
        message = await asyncio.wait_for(client.recv(), timeout=remaining)
        if _is_screencast_frame(message, session_id, generation):
            return message


async def _assert_no_screencast_frame(
    client: RawCdpClient,
    session_id: str,
    generation: int,
    duration: float,
    label: str,
) -> None:
    deadline = asyncio.get_running_loop().time() + duration
    while True:
        remaining = deadline - asyncio.get_running_loop().time()
        if remaining <= 0:
            return
        try:
            message = await asyncio.wait_for(client.recv(), timeout=remaining)
        except TimeoutError:
            return
        if _is_screencast_frame(message, session_id, generation):
            raise SmokeError(f"{label} unexpectedly received a screencast frame")


def _decode_screencast_frame(
    event: dict[str, Any],
) -> tuple[bytes, dict[str, Any]]:
    params = event.get("params")
    if not isinstance(params, dict):
        raise SmokeError(f"screencast frame has no params object: {event!r}")
    data = params.get("data")
    metadata = params.get("metadata")
    if not isinstance(data, str) or not data:
        raise SmokeError(f"screencast frame has no base64 data: {event!r}")
    if not isinstance(metadata, dict):
        raise SmokeError(f"screencast frame has no metadata object: {event!r}")
    try:
        return base64.b64decode(data, validate=True), metadata
    except ValueError as error:
        raise SmokeError("screencast frame returned invalid base64") from error


async def _run_moli_screencast(
    client: RawCdpClient,
    session_id: str,
    results: list[dict[str, Any]],
) -> None:
    _, start_response, start_seen = await _success(
        client,
        "Page.startScreencast",
        {
            "format": "jpeg",
            "quality": 80,
            "maxWidth": 400,
            "maxHeight": 300,
            "everyNthFrame": 1,
        },
        session_id=session_id,
    )
    visibility = next(
        (
            message
            for message in start_seen
            if message.get("sessionId") == session_id
            and message.get("method") == "Page.screencastVisibilityChanged"
        ),
        None,
    )
    if visibility is None:
        raise SmokeError("startScreencast did not emit screencastVisibilityChanged")
    assert_equal(visibility.get("params", {}).get("visible"), True, "screencast visibility")

    generation = 1
    initial_event = await _next_screencast_frame(
        client,
        session_id,
        generation,
        initial_messages=start_seen,
    )
    initial_jpeg, initial_metadata = _decode_screencast_frame(initial_event)
    assert_equal(jpeg_dimensions(initial_jpeg), (400, 300), "screencast JPEG dimensions")
    assert_equal(
        (initial_metadata.get("deviceWidth"), initial_metadata.get("deviceHeight")),
        (800.0, 600.0),
        "screencast source viewport metadata",
    )

    await _assert_no_screencast_frame(
        client,
        session_id,
        generation,
        1.15,
        "unacknowledged frame backpressure",
    )
    await _success(
        client,
        "Page.screencastFrameAck",
        {"sessionId": generation},
        session_id=session_id,
    )
    await _assert_no_screencast_frame(
        client,
        session_id,
        generation,
        1.25,
        "clean visual-state poll",
    )

    await _evaluate(
        client,
        session_id,
        "document.querySelector('#cards').style.display = 'none'",
    )
    mutated_event = await _next_screencast_frame(
        client,
        session_id,
        generation,
    )
    mutated_jpeg, mutated_metadata = _decode_screencast_frame(mutated_event)
    if mutated_metadata.get("timestamp", 0) - initial_metadata.get("timestamp", 0) < 0.9:
        raise SmokeError("screencast mutation frame violated the 1 FPS deadline")
    if mutated_jpeg == initial_jpeg:
        raise SmokeError("screencast mutation reused the previous encoded frame")

    await _success(
        client,
        "Page.screencastFrameAck",
        {"sessionId": generation},
        session_id=session_id,
    )
    await _success(client, "Page.stopScreencast", session_id=session_id)
    await _assert_no_screencast_frame(
        client,
        session_id,
        generation,
        1.1,
        "stopped screencast",
    )
    record(
        results,
        "layout_screencast_1fps",
        {
            "responseId": start_response["id"],
            "sessionRoute": session_id,
            "generation": generation,
            "format": "jpeg",
            "encodedWidth": 400,
            "encodedHeight": 300,
            "ackBackpressure": True,
            "cleanFrameSuppressed": True,
            "cleanPollRequiresNoAck": True,
            "mutationChangedFrame": True,
        },
    )


async def _run_moli_tree_scope_universe_capture(
    client: RawCdpClient,
    session_id: str,
    results: list[dict[str, Any]],
) -> None:
    await _evaluate(
        client,
        session_id,
        r"""
(() => {
  document.documentElement.style.cssText = 'margin:0;background:white';
  document.body.style.cssText = 'margin:0;width:800px';
  document.body.replaceChildren();
  for (let index = 0; index < 104; index += 1) {
    const host = document.createElement('section');
    host.style.cssText = 'display:inline-block;width:4px;height:4px;background:rgb(20,90,160)';
    document.body.appendChild(host);
    const root = host.attachShadow({mode: index % 2 === 0 ? 'open' : 'closed'});
    root.append(String(index % 10));
    if (index % 16 === 0) {
      const nestedHost = document.createElement('article');
      root.appendChild(nestedHost);
      nestedHost.attachShadow({mode: 'open'}).append('nested');
    }
  }
  const frame = document.createElement('iframe');
  frame.style.cssText = 'display:block;width:320px;height:120px;border:0';
  document.body.appendChild(frame);
  const child = frame.contentDocument;
  child.documentElement.style.cssText = 'margin:0;background:rgb(240,245,250)';
  child.body.style.cssText = 'margin:0';
  for (let index = 0; index < 24; index += 1) {
    const host = child.createElement('section');
    host.style.cssText = 'display:inline-block;width:8px;height:8px';
    child.body.appendChild(host);
    host.attachShadow({mode: index % 2 === 0 ? 'open' : 'closed'}).append('child');
  }
})()
""",
    )

    loop = asyncio.get_running_loop()
    started = loop.time()
    first_png, _ = await _capture(client, session_id)
    first_elapsed_ms = round((loop.time() - started) * 1000)
    started = loop.time()
    second_png, _ = await _capture(client, session_id)
    second_elapsed_ms = round((loop.time() - started) * 1000)
    if second_png != first_png:
        raise SmokeError("stable Shadow Root universe changed consecutive screenshot pixels")
    decoded = decode_png(second_png)
    assert_equal(
        (decoded.width, decoded.height),
        (800, 600),
        "Shadow Root universe screenshot dimensions",
    )
    record(
        results,
        "layout_shadow_tree_scope_universe",
        {
            "documentShadowRoots": 111,
            "childDocumentShadowRoots": 24,
            "openAndClosedRoots": True,
            "stableConsecutivePixels": True,
            "firstCaptureMs": first_elapsed_ms,
            "secondCaptureMs": second_elapsed_ms,
        },
    )


async def run_layout_screenshot_group(
    endpoint: str,
    fixture: str,
    results: list[dict[str, Any]],
) -> None:
    version = await discover_browser_version(endpoint)
    is_moli = isinstance(version.get("Moli-Version"), str)
    client = await connect_raw_cdp(endpoint)
    target_id: str | None = None
    try:
        target_id, session_id = await _open_target(
            client,
            f"{fixture}/layout-screenshot-poc",
        )
        initial_png, initial_response = await _capture(client, session_id)
        initial = decode_png(initial_png)
        assert_equal(
            (initial.width, initial.height),
            (800, 600),
            "viewport screenshot IHDR dimensions",
        )
        assert_equal(initial.pixel(50, 20), (240, 40, 40, 255), "red flex card")
        assert_equal(initial.pixel(150, 20), (40, 200, 80, 255), "green flex card")
        assert_equal(initial.pixel(250, 20), (40, 100, 240, 255), "blue flex card")
        assert_equal(initial.pixel(700, 500), (255, 255, 255, 255), "initial canvas")
        if initial.distinct_color_count() <= 8:
            raise SmokeError("fixture screenshot should contain more than eight colors")

        await _evaluate(
            client,
            session_id,
            "document.documentElement.style.backgroundColor = 'rgb(20, 30, 40)'",
        )
        paint_png, _ = await _capture(client, session_id)
        paint = decode_png(paint_png)
        assert_equal(paint.pixel(700, 500), (20, 30, 40, 255), "paint mutation canvas")
        if paint_png == initial_png:
            raise SmokeError("paint mutation reused the initial screenshot bytes")

        await _evaluate(
            client,
            session_id,
            "document.querySelector('#cards').style.flexDirection = 'column'",
        )
        layout_png, _ = await _capture(client, session_id)
        layout = decode_png(layout_png)
        assert_equal(layout.pixel(150, 20), (255, 255, 255, 255), "row slot after column mutation")
        assert_equal(layout.pixel(50, 60), (40, 200, 80, 255), "green card after column mutation")
        if layout_png == paint_png:
            raise SmokeError("layout mutation did not rebuild screenshot geometry")

        await _run_capture_surface_matrix(client, session_id, results)

        record(
            results,
            "layout_screenshot_websocket_mutations",
            {
                "engine": "moli" if is_moli else "chromium",
                "width": initial.width,
                "height": initial.height,
                "distinctColors": initial.distinct_color_count(),
                "responseId": initial_response["id"],
                "sessionRoute": initial_response["sessionId"],
                "devtoolsPngQuality": 100,
            },
        )
        if is_moli:
            await _run_moli_screencast(client, session_id, results)
            await _run_moli_tree_scope_universe_capture(client, session_id, results)
    finally:
        if target_id is not None:
            try:
                await _success(client, "Target.closeTarget", {"targetId": target_id})
            except Exception:
                pass
        await client.websocket.close()

    async with async_playwright() as playwright:
        browser = await playwright.chromium.connect_over_cdp(endpoint, timeout=10_000)
        try:
            await _check_image_replacement(browser, fixture, results, "lazy" if is_moli else "chromium")
        finally:
            await browser.close()

    if is_moli:
        await _run_default_mock_boundary(fixture, results)
        await _run_realtime_playwright_screenshot(fixture, results)


async def _run_default_mock_boundary(
    fixture: str,
    results: list[dict[str, Any]],
) -> None:
    serve = await start_moli_serve(layout=False)
    endpoint = await wait_for_browser_endpoint(serve)
    client: RawCdpClient | None = None
    target_id: str | None = None
    try:
        client = await connect_raw_cdp(endpoint)
        target_id, session_id = await _open_target(
            client,
            f"{fixture}/layout-screenshot-poc",
        )
        message_id = await client.send(
            "Page.captureScreenshot",
            {},
            session_id=session_id,
        )
        response, _ = await _response_for_id(client, message_id)
        assert_equal(response.get("id"), message_id, "default-mock screenshot response id")
        assert_equal(
            response.get("sessionId"),
            session_id,
            "default-mock screenshot response session route",
        )
        assert_equal(
            response.get("error"),
            {"code": -32000, "message": SCREENSHOT_UNSUPPORTED},
            "default-mock screenshot capability error",
        )
        if "result" in response:
            raise SmokeError(f"default-mock screenshot exposed a result: {response!r}")
        screenshot_error = response["error"]

        message_id = await client.send(
            "Page.startScreencast",
            {"format": "jpeg", "quality": 80},
            session_id=session_id,
        )
        response, _ = await _response_for_id(client, message_id)
        assert_equal(response.get("id"), message_id, "default-mock screencast response id")
        assert_equal(
            response.get("sessionId"),
            session_id,
            "default-mock screencast response session route",
        )
        assert_equal(
            response.get("error"),
            {"code": -32000, "message": SCREENCAST_UNSUPPORTED},
            "default-mock screencast capability error",
        )
        if "result" in response:
            raise SmokeError(f"default-mock screencast exposed a result: {response!r}")
        record(
            results,
            "layout_screenshot_default_mock_boundary",
            {
                "error": screenshot_error,
                "screencastError": response["error"],
                "resultOmitted": True,
            },
        )
    finally:
        if client is not None:
            if target_id is not None:
                try:
                    await _success(client, "Target.closeTarget", {"targetId": target_id})
                except Exception:
                    pass
            await client.websocket.close()
        await stop_browser(serve)


async def _run_realtime_playwright_screenshot(
    fixture: str,
    results: list[dict[str, Any]],
) -> None:
    serve = await start_moli_serve(layout=False, extra_args=("--realtime",))
    try:
        endpoint = await wait_for_browser_endpoint(serve)
        async with async_playwright() as playwright:
            browser = await playwright.chromium.connect_over_cdp(endpoint, timeout=10_000)
            try:
                await _check_image_replacement(browser, fixture, results, "realtime")
                await _check_screenshot_after_blocked_iframe(browser, fixture, results)
            finally:
                await browser.close()
    finally:
        await stop_browser(serve)


async def _check_image_replacement(
    browser: Any,
    fixture: str,
    results: list[dict[str, Any]],
    engine: str,
) -> None:
    # Both PNGs are 34x24. A size change could hide a missed paint invalidation.
    red = (
        "iVBORw0KGgoAAAANSUhEUgAAACIAAAAYCAIAAAAQxLheAAAAJUlEQVR4nGN4FeZMB8Qwas2o"
        "NaPWjFozas2oNaPWjFozag1pCABGYdHNacFJlwAAAABJRU5ErkJggg=="
    )
    green = base64.b64decode(
        "iVBORw0KGgoAAAANSUhEUgAAACIAAAAYCAIAAAAQxLheAAAAJElEQVR4nGNg2MJADzRqzag1"
        "o9aMWjNqzag1o9aMWjNqDWkIAM72Pd+s0S9SAAAAAElFTkSuQmCC"
    )
    image = f'<img id="image" src="data:image/png;base64,{red}">'
    embedded = (
        '<svg width="100" height="100"><g><foreignObject width="100" height="100">'
        f'{image}</foreignObject></g></svg>'
    )
    # Exercise each tree in isolation. Repainting an ordinary image must
    # not incidentally refresh an otherwise stale embedded SVG snapshot.
    for tree, markup in (("html", image), ("foreignObject", embedded)):
        case = f"image_replacement_{engine}_{tree}"
        context = await browser.new_context(viewport={"width": 160, "height": 100})
        requested = asyncio.Event()
        release = asyncio.Event()
        try:
            page = await context.new_page()
            cdp = await new_cdp_session(context, page)

            async def hold_replacement(route: Any) -> None:
                requested.set()
                await release.wait()
                await route.fulfill(content_type="image/png", body=green)

            async def pixel() -> tuple[int, int, int, int]:
                shot = await cdp.send("Page.captureScreenshot", {"format": "png"})
                return decode_png(base64.b64decode(shot["data"])).pixel(4, 4)

            async def serve_image_page(route: Any) -> None:
                await route.fulfill(
                    content_type="text/html",
                    body="<!doctype html><style>body{margin:0}img,svg{display:block}</style>" + markup,
                )

            url = f"{fixture}/{case}"
            await page.route(url, serve_image_page)
            await page.route(f"{fixture}/replacement.png", hold_replacement)
            await page.goto(url, timeout=10_000)
            before = await pixel()
            assert_equal(before, (234, 86, 67, 255), f"{case} initial image")
            await page.evaluate("""() => {
                const img = document.getElementById("image");
                window.replacement = new Promise((resolve, reject) => {
                    img.onload = () => resolve(img.naturalWidth);
                    img.onerror = () => reject(new Error("replacement failed"));
                });
                img.src = "/replacement.png";
            }""")
            await asyncio.wait_for(requested.wait(), timeout=5)
            width = await page.evaluate("""() => {
                document.body.style.width = "161px";
                void document.body.offsetWidth;
                return document.getElementById("image").getBoundingClientRect().width;
            }""")
            assert_equal(width, 34, "retained image width during outer layout")
            assert_equal(await pixel(), before, "retained pixels while replacement is blocked")
            release.set()
            loaded = await asyncio.wait_for(page.evaluate("window.replacement"), timeout=5)
            assert_equal(loaded, 34, "replacement load width")
            after = await pixel()
            assert_equal(after, (0, 180, 0, 255), f"{case} same-size pixels after load")
            record(results, case, {"before": before, "after": after})
        finally:
            release.set()
            await context.close()


async def _check_screenshot_after_blocked_iframe(
    browser: Any,
    fixture: str,
    results: list[dict[str, Any]],
) -> None:
    context = await browser.new_context(viewport={"width": 400, "height": 300})
    child_requested = asyncio.Event()
    release_child_response = asyncio.Event()
    parent_url = f"{fixture}/realtime-screenshot-parent"
    child_url = f"http://localhost:{urlsplit(fixture).port}/realtime-screenshot-child"
    try:
        page = await context.new_page()

        async def serve_parent(route: Any) -> None:
            await route.fulfill(
                content_type="text/html",
                body=f'<!doctype html><h1>parent</h1><iframe src="{child_url}"></iframe>',
            )

        async def serve_child(route: Any) -> None:
            child_requested.set()
            await release_child_response.wait()
            await route.fulfill(
                content_type="text/html",
                headers={"content-security-policy": "frame-ancestors 'none'"},
                body="<!doctype html><h1>This document should be blocked</h1>",
            )

        await page.route(parent_url, serve_parent)
        await page.route(child_url, serve_child)
        await page.goto(parent_url, wait_until="domcontentloaded", timeout=10_000)
        await asyncio.wait_for(child_requested.wait(), timeout=5)

        cdp = await new_cdp_session(context, page)
        frame_id = (await cdp.send("Page.getFrameTree"))["frameTree"]["frame"]["id"]
        loop = asyncio.get_running_loop()
        utility_world: asyncio.Future[int] = loop.create_future()

        def context_created(params: dict[str, Any]) -> None:
            execution_context = params["context"]
            aux_data = execution_context.get("auxData", {})
            if (
                aux_data.get("frameId") == frame_id
                and aux_data.get("type") == "isolated"
                and not utility_world.done()
            ):
                utility_world.set_result(execution_context["id"])

        cdp.on("Runtime.executionContextCreated", context_created)
        await cdp.send("Runtime.enable")
        context_id = await asyncio.wait_for(utility_world, timeout=5)

        binding = "__moliSmokeScreenshotFontWait"
        font_wait: asyncio.Future[str] = loop.create_future()

        def binding_called(params: dict[str, Any]) -> None:
            if (
                params.get("name") == binding
                and params.get("executionContextId") == context_id
                and not font_wait.done()
            ):
                font_wait.set_result(params["payload"])

        cdp.on("Runtime.bindingCalled", binding_called)
        await cdp.send("Runtime.addBinding", {"name": binding, "executionContextId": context_id})
        # Release the iframe only after Playwright has obtained the real ready
        # promise in its utility world.
        installed = await cdp.send("Runtime.evaluate", {
            "contextId": context_id,
            "expression": f"""(() => {{
                const ready = Object.getOwnPropertyDescriptor(FontFaceSet.prototype, 'ready');
                Object.defineProperty(FontFaceSet.prototype, 'ready', {{
                    ...ready,
                    get() {{
                        const promise = ready.get.call(this);
                        globalThis.{binding}(document.readyState);
                        return promise;
                    }},
                }});
            }})()""",
        })
        if installed.get("exceptionDetails"):
            raise SmokeError(f"could not observe Playwright's font readiness wait: {installed!r}")

        async with asyncio.TaskGroup() as tasks:
            screenshot = tasks.create_task(page.screenshot(timeout=10_000))
            ready_state = await asyncio.wait_for(font_wait, timeout=5)
            assert_equal(ready_state, "interactive", "font wait while the iframe is loading")
            release_child_response.set()
            await page.wait_for_load_state("load", timeout=10_000)

        if any(frame.url == child_url for frame in page.frames):
            raise SmokeError("iframe navigation committed despite frame-ancestors 'none'")
        image = decode_png(screenshot.result())
        assert_equal((image.width, image.height), (400, 300), "realtime Playwright screenshot size")
        record(
            results,
            "layout_realtime_playwright_screenshot_after_blocked_iframe",
            {"readyStateAtFontWait": ready_state, "width": image.width, "height": image.height},
        )
    finally:
        release_child_response.set()
        await context.close()
