"""Helpers for running WPT ``.any.js`` fixtures through a window wrapper."""

from __future__ import annotations

from urllib.parse import parse_qsl, unquote_plus, urlencode, urlsplit, urlunsplit

ANY_JS_WRAPPER_QUERY_KEY = "moli-wpt-any"
ANY_JS_WINDOW_GLOBAL = "window"
ANY_JS_DEDICATED_WORKER_GLOBAL = "dedicatedworker"
ANY_JS_WORKER_SCRIPT_SUFFIX = ".any.worker.js"
ANY_JS_SOURCE_SCRIPT_SUFFIX = ".any.js"
SCRIPT_JS_WRAPPER_QUERY_KEY = "moli-wpt-script"
SCRIPT_JS_WINDOW_GLOBAL = "window"
SCRIPT_JS_DEDICATED_WORKER_GLOBAL = "dedicatedworker"
WINDOW_JS_SOURCE_SCRIPT_SUFFIX = ".window.js"
WORKER_JS_SOURCE_SCRIPT_SUFFIX = ".worker.js"

SCRIPT_WRAPPER_SOURCES = (
    (".any.worker.html", ANY_JS_SOURCE_SCRIPT_SUFFIX),
    (".any.html", ANY_JS_SOURCE_SCRIPT_SUFFIX),
    (".window.html", WINDOW_JS_SOURCE_SCRIPT_SUFFIX),
    (".worker.html", WORKER_JS_SOURCE_SCRIPT_SUFFIX),
)


def generated_wrapper_source(path: str) -> str | None:
    for wrapper, source in SCRIPT_WRAPPER_SOURCES:
        if path.endswith(wrapper):
            return path.removesuffix(wrapper) + source
    return None


def is_any_js_case_path(case_path: str) -> bool:
    return urlsplit(case_path.lstrip("/")).path.endswith(ANY_JS_SOURCE_SCRIPT_SUFFIX)


def is_any_js_worker_script_path(case_path: str) -> bool:
    return urlsplit(case_path.lstrip("/")).path.endswith(ANY_JS_WORKER_SCRIPT_SUFFIX)


def any_js_wrapper_global(query: str) -> str | None:
    for key, value in parse_qsl(query, keep_blank_values=True):
        if key == ANY_JS_WRAPPER_QUERY_KEY:
            return value or ANY_JS_WINDOW_GLOBAL
    return None


def is_window_js_case_path(case_path: str) -> bool:
    return urlsplit(case_path.lstrip("/")).path.endswith(WINDOW_JS_SOURCE_SCRIPT_SUFFIX)


def is_worker_js_case_path(case_path: str) -> bool:
    return urlsplit(case_path.lstrip("/")).path.endswith(WORKER_JS_SOURCE_SCRIPT_SUFFIX)


def is_script_js_case_path(case_path: str) -> bool:
    return is_window_js_case_path(case_path) or is_worker_js_case_path(case_path)


def script_js_wrapper_global(query: str) -> str | None:
    for key, value in parse_qsl(query, keep_blank_values=True):
        if key == SCRIPT_JS_WRAPPER_QUERY_KEY:
            return value or SCRIPT_JS_WINDOW_GLOBAL
    return None


def normalize_any_js_window_case_path(case_path: str) -> str:
    """Return an explicit case path that asks the fixture server for a wrapper.

    WPT ``.any.js`` files are script resources, not directly navigable test
    pages. The benchmark opts selected semantic suites into script enumeration;
    an explicit ``--case path.any.js`` also runs the window-global variant so
    other suites, such as wasm/jsapi, remain measurable in focused runs.
    """

    case_path = case_path.lstrip("/")
    parts = urlsplit(case_path)
    if (
        not parts.path.endswith(".any.js")
        or any_js_wrapper_global(parts.query) is not None
    ):
        return case_path
    return any_js_case_path_for_global(case_path, ANY_JS_WINDOW_GLOBAL)


def normalize_script_js_case_path(case_path: str) -> str:
    case_path = case_path.lstrip("/")
    parts = urlsplit(case_path)
    if script_js_wrapper_global(parts.query) is not None:
        return case_path
    if parts.path.endswith(WINDOW_JS_SOURCE_SCRIPT_SUFFIX):
        return script_js_case_path_for_global(case_path, SCRIPT_JS_WINDOW_GLOBAL)
    if parts.path.endswith(WORKER_JS_SOURCE_SCRIPT_SUFFIX):
        return script_js_case_path_for_global(case_path, SCRIPT_JS_DEDICATED_WORKER_GLOBAL)
    return case_path


def _with_wrapper_query(case_path: str, key: str, value: str) -> str:
    parts = urlsplit(case_path.lstrip("/"))
    authored_query = query_without_wrapper(parts.query, key)
    marker = urlencode({key: value})
    query = f"{authored_query}&{marker}" if authored_query else marker
    return urlunsplit(("", "", parts.path, query, parts.fragment))


def generated_script_page(case_path: str) -> str:
    """Map a runner case identifier to its generated WPT page URL."""
    parts = urlsplit(case_path)
    path = parts.path
    if path.endswith(ANY_JS_SOURCE_SCRIPT_SUFFIX):
        global_name = any_js_wrapper_global(parts.query)
        if global_name == ANY_JS_WINDOW_GLOBAL:
            suffix = ".any.html"
        elif global_name == ANY_JS_DEDICATED_WORKER_GLOBAL:
            suffix = ".any.worker.html"
        else:
            return case_path
        path = path.removesuffix(ANY_JS_SOURCE_SCRIPT_SUFFIX) + suffix
        query = query_without_any_js_wrapper(parts.query)
    else:
        global_name = script_js_wrapper_global(parts.query)
        if global_name == SCRIPT_JS_WINDOW_GLOBAL and path.endswith(WINDOW_JS_SOURCE_SCRIPT_SUFFIX):
            path = path.removesuffix(WINDOW_JS_SOURCE_SCRIPT_SUFFIX) + ".window.html"
        elif global_name == SCRIPT_JS_DEDICATED_WORKER_GLOBAL and path.endswith(WORKER_JS_SOURCE_SCRIPT_SUFFIX):
            path = path.removesuffix(WORKER_JS_SOURCE_SCRIPT_SUFFIX) + ".worker.html"
        else:
            return case_path
        query = query_without_script_js_wrapper(parts.query)
    return urlunsplit(("", "", path, query, parts.fragment))


def any_js_case_path_for_global(case_path: str, global_name: str) -> str:
    """Return a wrapper case path for a specific ``.any.js`` global."""
    return _with_wrapper_query(case_path, ANY_JS_WRAPPER_QUERY_KEY, global_name)


def script_js_case_path_for_global(case_path: str, global_name: str) -> str:
    return _with_wrapper_query(case_path, SCRIPT_JS_WRAPPER_QUERY_KEY, global_name)


def legacy_variant_query(query: str) -> str:
    return urlencode(parse_qsl(query, keep_blank_values=True))


def any_js_worker_script_path(case_path: str) -> str:
    """Return the WPT-style dedicated worker wrapper path for a ``.any.js`` case."""

    parts = urlsplit(case_path.lstrip("/"))
    if not parts.path.endswith(ANY_JS_SOURCE_SCRIPT_SUFFIX):
        return case_path.lstrip("/")
    worker_path = (
        parts.path.removesuffix(ANY_JS_SOURCE_SCRIPT_SUFFIX)
        + ANY_JS_WORKER_SCRIPT_SUFFIX
    )
    return urlunsplit(("", "", worker_path, parts.query, parts.fragment))


def any_js_source_script_path(worker_script_path: str) -> str:
    """Return the source ``.any.js`` path for a dedicated worker wrapper path."""

    parts = urlsplit(worker_script_path.lstrip("/"))
    if not parts.path.endswith(ANY_JS_WORKER_SCRIPT_SUFFIX):
        return worker_script_path.lstrip("/")
    source_path = (
        parts.path.removesuffix(ANY_JS_WORKER_SCRIPT_SUFFIX)
        + ANY_JS_SOURCE_SCRIPT_SUFFIX
    )
    return urlunsplit(("", "", source_path, parts.query, parts.fragment))


def query_without_any_js_wrapper(query: str) -> str:
    return query_without_wrapper(query, ANY_JS_WRAPPER_QUERY_KEY)


def query_without_script_js_wrapper(query: str) -> str:
    return query_without_wrapper(query, SCRIPT_JS_WRAPPER_QUERY_KEY)


def query_without_wrapper(query: str, wrapper_key: str) -> str:
    # Test URLs distinguish a bare flag from an empty value and may compare
    # the received query with the spelling in META: variant.
    return "&".join(
        part for part in query.split("&")
        if unquote_plus(part.partition("=")[0]) != wrapper_key
    )
