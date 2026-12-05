"""Static fixture server that serves the upstream WPT tree on loopback +
optional global IPv6 (for engines like Obscura that reject loopback fixtures).

The server intercepts ``/resources/testharnessreport.js`` and replaces it with
a small bridge that captures testharness completion into ``window.__bench_wpt__``.
Most other paths are served directly from ``../wpt``. The static server also
implements a small subset of WPT fixture behavior needed by the benchmark:
``.sub.`` files get byte-level replacement for core host/port variables, and
``.headers`` sidecars plus ``pipe=header(Name,Value)``,
``pipe=status(NNN)`` and ``pipe=trickle(dN)`` are translated into simple static
response metadata and whole-response delays.
It also implements explicitly-listed WPT Python handlers, including shared
Fetch abort state and streaming responses, without a general wptserve runtime, and
carries a small set of legacy resource aliases for WPT checkouts where older
fixture paths have moved.

This is deliberately a v1 static server: it does NOT run wptserve Python
handlers generally, does NOT support .h2 endpoints, and does NOT proxy
arbitrary cross-origin tests. Cases requiring those features must be filtered
out at the case-set selection layer.
"""

from __future__ import annotations

import base64
import errno
import hashlib
import html
import http.client
import io
import json
import math
import mimetypes
import os
import random
import re
import socket
import ssl
import struct
import subprocess
import sys
import threading
import time
import uuid
from collections.abc import Callable, Mapping
from datetime import datetime
from email import policy
from email.parser import BytesParser
from html import escape as html_escape
from email.utils import formatdate
from http.cookies import CookieError, SimpleCookie
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from itertools import product
from pathlib import Path
from urllib.parse import parse_qs, parse_qsl, quote, unquote, urlencode, urlparse, urlsplit, urlunsplit

from .any_js import (
    ANY_JS_DEDICATED_WORKER_GLOBAL,
    ANY_JS_WINDOW_GLOBAL,
    any_js_source_script_path,
    any_js_worker_script_path,
    any_js_wrapper_global,
    generated_script_page,
    generated_wrapper_source,
    is_any_js_worker_script_path,
    legacy_variant_query,
    query_without_any_js_wrapper,
    query_without_script_js_wrapper,
    query_without_wrapper,
    script_js_wrapper_global,
    SCRIPT_JS_DEDICATED_WORKER_GLOBAL,
    SCRIPT_JS_WINDOW_GLOBAL,
)

from .case_set import (
    ANY_JS_WINDOW_QUERY_NAME,
    ANY_JS_WINDOW_QUERY_VALUE,
    WINDOW_JS_WINDOW_QUERY_NAME,
    WINDOW_JS_WINDOW_QUERY_VALUE,
    parse_any_js_meta,
)
from .pipes import WptPipeError, parse_pipe_commands
from .tls import FixtureCertificateAuthority


# Match wptserve's bounded header count for both requests and responses.
http.client._MAXHEADERS = 512


DEFAULT_TESTHARNESS_TIMEOUT_SECONDS = 10.0
MAX_REQUEST_BODY_BYTES = 16 * 1024 * 1024
MAX_REQUEST_BODY_LINE_BYTES = 64 * 1024
COMMON_REDIRECT_PATH = "/common/redirect.py"
FETCH_EMPTY_LOCATION_PATH = "/fetch/api/resources/redirect-empty-location.py"
COMMON_ECHO_PATH = "/common/echo.py"
COMMON_SLOW_PATH = "/common/slow.py"
CLEAR_SITE_DATA_ECHO_PATH = "/clear-site-data/support/echo-clear-site-data.py"
CLEAR_SITE_DATA_CONTROLLED_PATH = "/clear-site-data/support/controlled-endpoint.py"
CLEAR_SITE_DATA_COOKIE_PATH = "/clear-site-data/support/clear-site-data-cookie.py"
CLEAR_SITE_DATA_ECHO_BODY = b"""<!doctype html>
<title>Clear-Site-Data</title>
<script src="test_utils.sub.js"></script>
<script>
Promise.all(TestUtils.DATATYPES.map(async datatype => [
  datatype.name, await datatype.isEmpty()
])).then(entries => window.top.postMessage(Object.fromEntries(entries), "*"));
</script>
"""
SERVICE_WORKER_REQUEST_HEADERS_PATH = "/service-workers/service-worker/resources/request-headers.py"
SERVICE_WORKER_ACCESS_CONTROL_PATH = "/service-workers/service-worker/resources/fetch-access-control.py"
SERVICE_WORKER_REQUEST_RESOURCE_PATHS = {
    SERVICE_WORKER_REQUEST_HEADERS_PATH,
    SERVICE_WORKER_ACCESS_CONTROL_PATH,
}
EVENTSOURCE_MESSAGE_PATH = "/eventsource/resources/message.py"
CLEAR_SITE_DATA_COOKIE_PATH = "/clear-site-data/support/clear-site-data-cookie.py"
CLEAR_SITE_DATA_CACHE_PATH = "/clear-site-data/support/clear-site-data-cache.py"
IFRAME_STASH_PATH = "/html/semantics/embedded-content/the-iframe-element/stash.py"
DISPATCHER_PATH = "/common/dispatcher/dispatcher.py"
REMOTE_CONTEXT_EXECUTOR_PATH = (
    "/html/browsers/browsing-the-web/remote-context-helper/resources/executor-window.py"
)
REMOTE_CONTEXT_RESOURCE_PATHS = {DISPATCHER_PATH, REMOTE_CONTEXT_EXECUTOR_PATH}
PRELOAD_COUNT_PATH = "/preload/resources/preload-count.py"
PRELOAD_COUNT_KEY = "a8697ae7-c8cb-4dbd-a8ef-27111dc7042f"
DOCUMENT_CHARSET_FIXTURES = {
    "/html/syntax/charset/resources/bogus-charset-http.py": b"\xa2\n",
    "/html/syntax/charset/resources/bogus-charset-http-valid-meta.py":
        b"<meta charset=windows-1251>\xa2\n",
}
XHR_DOCUMENT_FIXTURES = {
    "/xhr/resources/win-1252-xml.py": ("application/xml;charset=windows-1252", b"<\xff/>"),
    # The upstream handler returns a Unicode string, encoded by wptserve as UTF-8.
    "/xhr/resources/win-1252-html.py": ("text/html;charset=windows-1252", b"\xc3\xbf"),
    "/xhr/resources/invalid-utf8-html.py": ("text/html;charset=utf-8", b"\xff"),
    "/xhr/resources/shift-jis-html.py": ("text/html;charset=shift-jis", b"\x83e\x83X\x83g"),
    "/xhr/resources/img-utf8-html.py": ("text/html;charset=utf-8", b"<img>foo"),
    "/xhr/resources/empty-div-utf8-html.py": ("text/html;charset=utf-8", b"<!DOCTYPE html><div></div>"),
}
XHR_RESOURCE_PATHS = {
    "/xhr/resources/requri.py",
    "/xhr/resources/redirect.py",
    "/xhr/resources/inspect-headers.py",
    "/xhr/resources/headers.py",
    "/xhr/resources/echo-headers.py",
    "/xhr/resources/content.py",
    "/xhr/resources/corsenabled.py",
    "/xhr/resources/access-control-basic-put-allow.py",
    "/xhr/resources/access-control-preflight-request-allow-headers-returns-star.py",
    "/xhr/resources/echo-content-type.py",
    "/xhr/resources/status.py",
    "/xhr/resources/last-modified.py",
    "/xhr/resources/bad-chunk-encoding.py",
    "/xhr/resources/infinite-redirects.py",
    *XHR_DOCUMENT_FIXTURES,
}
FETCH_ABORT_RESOURCE_PATHS = {
    "/fetch/api/resources/stash-put.py",
    "/fetch/api/resources/stash-take.py",
    "/fetch/api/resources/infinite-slow-response.py",
}
FETCH_RANGE_RESOURCE_PATHS = {
    "/fetch/range/resources/long-wav.py",
    "/fetch/range/resources/stash-take.py",
}
FETCH_PREFLIGHT_RESOURCE_PATHS = {
    "/fetch/api/resources/preflight.py",
    "/fetch/api/resources/clean-stash.py",
}
FETCH_REDIRECT_RESOURCE_PATHS = {
    "/fetch/api/resources/redirect.py",
    "/fetch/api/resources/redirect-empty-location.py",
}
FETCH_INSPECT_HEADERS_PATH = "/fetch/api/resources/inspect-headers.py"
FETCH_CONTENT_TYPE_PATH = "/fetch/content-type/resources/content-type.py"
SERVICE_WORKER_SCRIPT_RESOURCE_PATHS = {
    "/service-workers/service-worker/resources/mime-type-worker.py",
    "/service-workers/service-worker/resources/import-mime-type-worker.py",
    "/service-workers/service-worker/resources/malformed-worker.py",
    "/service-workers/service-worker/resources/invalid-chunked-encoding.py",
    "/service-workers/service-worker/resources/invalid-chunked-encoding-with-flush.py",
    "/service-workers/service-worker/resources/redirect.py",
    "/service-workers/service-worker/resources/scope1/redirect.py",
    "/service-workers/service-worker/resources/update-worker.py",
    "/service-workers/service-worker/resources/update-worker-from-file.py",
    "/service-workers/service-worker/resources/update-during-installation-worker.py",
    "/service-workers/service-worker/ServiceWorkerGlobalScope/resources/update-worker.py",
    "/service-workers/service-worker/resources/import-scripts-version.py",
    "/service-workers/service-worker/resources/import-scripts-get.py",
    "/service-workers/service-worker/resources/import-scripts-echo.py",
    "/service-workers/service-worker/resources/subdir/import-scripts-echo.py",
    "/service-workers/service-worker/resources/scope2/import-scripts-echo.py",
}
SERVICE_WORKER_MALFORMED_SCRIPTS = {
    "parse-error": 'var foo = function() {;',
    "undefined-error": 'foo.bar = 42;',
    "uncaught-exception": 'throw new DOMException("AbortError");',
    "caught-exception": 'try { throw new Error; } catch(e) {}',
    "import-malformed-script": 'importScripts("malformed-worker.py?parse-error");',
    "import-no-such-script": 'importScripts("no-such-script.js");',
    "top-level-await": 'await Promise.resolve(1);',
    "instantiation-error": 'import nonexistent from "./imported-module-script.js";',
    "instantiation-error-and-top-level-await":
        'import nonexistent from "./imported-module-script.js"; await Promise.resolve(1);',
}
LINK_STYLESHEET_COUNTER_PATH = (
    "/html/semantics/document-metadata/the-link-element/stylesheet.py"
)
JSON_THEN_JS_PATH = "/html/semantics/scripting-1/the-script-element/serve-json-then-js.py"
JSON_LOAD_ERROR_PATH = (
    "/html/semantics/scripting-1/the-script-element/json-module/load-error-events.py"
)
NAVIGATION_SECOND_VISIT_PATH = (
    "/navigation-api/navigation-methods/return-value/resources/"
    "204-205-download-on-second-visit.py"
)
BENCH_TIMEOUT_MULTIPLIER_QUERY = "__moli_bench_timeout_multiplier"
FORM_ECHO_PATH = "/html/semantics/forms/form-submission-0/form-echo.py"
FORM_SUBMISSION_PATH = (
    "/html/semantics/forms/form-submission-0/resources/form-submission.py"
)
ESCAPED_FORM_BODY_ECHO_PATH = "/FileAPI/file/resources/echo-content-escaped.py"
BENCH_REPORT_BRIDGE_SRC_RE = re.compile(
    rb"(?P<prefix>\bsrc\s*=\s*)(?P<quote>['\"])"
    rb"/resources/testharnessreport\.js(?P=quote)",
    re.IGNORECASE,
)


BENCH_REPORT_BRIDGE_TEMPLATE = b"""\
/* Moli benchmark testharnessreport.js bridge.
 *
 * Captures completion into window.__bench_wpt__ via three independent paths so
 * an engine-specific bug in one path does not cost us the whole result:
 *   A. add_completion_callback -> full snapshot (preferred, matches WPT report).
 *   B. add_result_callback     -> incremental per-test accumulator (fallback if
 *                                 notify_complete in testharness.js never fires
 *                                 because of an engine bug in its post-result
 *                                 cleanup path).
 *   C. wrapped done()          -> publish current accumulator synchronously the
 *                                 moment the test page calls done(); marks the
 *                                 result with source="done-hook" so the runner
 *                                 can distinguish a "real" harness completion
 *                                 from an opportunistic snapshot.
 *
 * The runner picks the highest-fidelity payload available (A > B > C).
 * The bridge disables testharness's in-page report UI because many WPT cases
 * deliberately replace document.body during the test. Keeping the UI enabled
 * can leave testharness with a detached #log node and make completion throw
 * before callbacks are published.
 */
(function() {
  var initialCasePath = (typeof location !== 'undefined' && location.pathname) ? (location.pathname + location.search) : null;
  var accumulator = {
    harness: { status: null, message: null },
    tests: [],
    source: null,
  };
  var byName = Object.create(null);

  function recordTest(t) {
    if (!t || typeof t !== 'object') return;
    var name = typeof t.name === 'string' ? t.name : null;
    var entry = {
      name: name,
      status: typeof t.status === 'number' ? t.status : null,
      message: t.message ? String(t.message) : null,
    };
    if (name !== null && byName[name] !== undefined) {
      accumulator.tests[byName[name]] = entry;
    } else {
      if (name !== null) byName[name] = accumulator.tests.length;
      accumulator.tests.push(entry);
    }
  }

  function publish(source, harness_status) {
    accumulator.source = source;
    if (harness_status && typeof harness_status === 'object') {
      if (typeof harness_status.status === 'number') {
        accumulator.harness.status = harness_status.status;
      }
      if (harness_status.message) {
        accumulator.harness.message = String(harness_status.message);
      }
    }
    if (source === 'incremental') {
      window.__bench_wpt__ = {
        case_path: initialCasePath,
        harness: {
          status: accumulator.harness.status,
          message: accumulator.harness.message,
        },
        tests: [],
        partial_count: accumulator.tests.length,
        source: source,
      };
      return;
    }
    var snapshot = {
      case_path: initialCasePath,
      harness: { status: accumulator.harness.status, message: accumulator.harness.message },
      tests: accumulator.tests.slice(),
      source: source,
    };
    var body = null;
    try {
      body = JSON.stringify(snapshot);
      try {
        var node = document.getElementById('__bench_wpt_payload');
        if (!node) {
          node = document.createElement('pre');
          node.id = '__bench_wpt_payload';
          node.hidden = true;
          (document.documentElement || document).appendChild(node);
        }
        node.textContent = body;
      } catch (domErr) {
        try { window.__bench_wpt_dom_err__ = String(domErr); } catch (domStoreErr) {}
      }
      // Large synchronous uploads can strand the renderer event loop when
      // several engine processes finish together. Their complete snapshot is
      // already in the hidden DOM payload for the CLI stdout fallback.
      if (body.length <= 60000) {
        try {
          var xhr = new XMLHttpRequest();
          xhr.open('POST', '/__bench__/result', false);
          xhr.setRequestHeader('Content-Type', 'application/json');
          xhr.send(body);
        } catch (e0) {}
      }
    } catch (e) {
      try { window.__bench_wpt_publish_err__ = String(e); } catch (e2) {}
    }
    window.__bench_wpt__ = snapshot;
  }

  function fullSnapshot(tests, harness_status) {
    accumulator.tests = [];
    byName = Object.create(null);
    if (Array.isArray(tests)) {
      for (var i = 0; i < tests.length; i++) recordTest(tests[i]);
    }
    publish('completion-callback', harness_status);
  }

  function canPublishDoneFallback() {
    return accumulator.tests.length > 0 ||
      typeof accumulator.harness.status === 'number';
  }

  var trace = [];
  window.__bench_wpt_trace__ = trace;
  trace.push({ts: 0, cc: typeof add_completion_callback, rc: typeof add_result_callback, dn: typeof done});

  function install() {
    if (typeof add_completion_callback !== 'function' ||
        typeof add_result_callback !== 'function' ||
        typeof done !== 'function') {
      trace.push({ts: Date.now(), wait: true, cc: typeof add_completion_callback});
      setTimeout(install, 5);
      return;
    }
    trace.push({ts: Date.now(), installing: true});
    try {
      if (typeof setup === 'function') setup({
        output: false,
        timeout_multiplier: __BENCH_TIMEOUT_MULTIPLIER__,
      });
    } catch (e) { trace.push({setupErr: String(e)}); }
    try { add_completion_callback(fullSnapshot); } catch (e) { trace.push({ccErr: String(e)}); }
    try { add_result_callback(function(t) { recordTest(t); publish('incremental', null); }); } catch (e) { trace.push({rcErr: String(e)}); }
    try {
      var origDone = window.done;
      window.done = function() {
        var ret;
        try { ret = origDone.apply(this, arguments); } catch (e) {
          accumulator.harness.status = -1;
          accumulator.harness.message = 'done() threw: ' + (e && e.message ? e.message : e);
        }
        if (window.__bench_wpt__ === undefined && canPublishDoneFallback()) {
          publish('done-hook', null);
        }
        setTimeout(function() {
          if ((!window.__bench_wpt__ || window.__bench_wpt__.source === 'done-hook') &&
              canPublishDoneFallback()) {
            publish('done-hook-late', null);
          }
        }, 50);
        return ret;
      };
    } catch (e) {}
  }
  install();
})();
"""


def _valid_timeout_multiplier(value: float | int | str | None) -> float:
    try:
        multiplier = float(value) if value is not None else 1.0
    except (TypeError, ValueError):
        return 1.0
    if not math.isfinite(multiplier) or multiplier <= 0:
        return 1.0
    return multiplier


def _js_number(value: float) -> bytes:
    multiplier = _valid_timeout_multiplier(value)
    return format(multiplier, ".12g").encode("ascii")


def _bench_report_bridge(timeout_multiplier: float = 1.0) -> bytes:
    return BENCH_REPORT_BRIDGE_TEMPLATE.replace(
        b"__BENCH_TIMEOUT_MULTIPLIER__",
        _js_number(timeout_multiplier),
    )


BENCH_REPORT_BRIDGE = _bench_report_bridge()


def _bridge_timeout_multiplier_from_query(query: str) -> float:
    for key, value in parse_qsl(query, keep_blank_values=True):
        if key == BENCH_TIMEOUT_MULTIPLIER_QUERY:
            return _valid_timeout_multiplier(value)
    return 1.0


def _normalize_harness_case_key(case_path: str) -> str:
    parsed = urlsplit(case_path)
    path = parsed.path.lstrip("/")
    if parsed.query:
        return f"{path}?{parsed.query}"
    return path


def _case_key_from_request(path: str, query: str) -> str:
    key = path.lstrip("/")
    if query:
        return f"{key}?{query}"
    return key


def _report_bridge_url(timeout_multiplier: float) -> bytes:
    return (
        b"/resources/testharnessreport.js?"
        + BENCH_TIMEOUT_MULTIPLIER_QUERY.encode("ascii")
        + b"="
        + _js_number(timeout_multiplier)
    )


def _inject_bench_report_bridge_config(body: bytes, timeout_multiplier: float) -> bytes:
    if _valid_timeout_multiplier(timeout_multiplier) == 1.0:
        return body
    report_url = _report_bridge_url(timeout_multiplier)

    def replace(match: re.Match[bytes]) -> bytes:
        return (
            match.group("prefix")
            + match.group("quote")
            + report_url
            + match.group("quote")
        )

    return BENCH_REPORT_BRIDGE_SRC_RE.sub(replace, body)


BENCH_TESTDRIVER_VENDOR_BRIDGE = (
    Path(__file__).with_name("testdriver_input.js").read_bytes()
    + b"""\
(function() {
  function normalizedLabelText(value) {
    return String(value || '').replace(/[\\t\\n\\f\\r ]+/g, ' ').trim();
  }

  function isElement(value) {
    return value && value.nodeType === 1;
  }

  function isLabelableElement(element) {
    if (!isElement(element)) return false;
    var localName = String(element.localName || '').toLowerCase();
    if (
      localName === 'button' ||
      localName === 'meter' ||
      localName === 'output' ||
      localName === 'progress' ||
      localName === 'select' ||
      localName === 'textarea'
    ) {
      return true;
    }
    return localName === 'input' && String(element.type || '').toLowerCase() !== 'hidden';
  }

  function resolveReferenceTarget(element) {
    if (!isElement(element) || !element.shadowRoot) {
      return element;
    }
    var referenceTarget = element.shadowRoot.referenceTarget;
    if (referenceTarget === '') {
      return null;
    }
    if (referenceTarget == null) {
      return element;
    }
    var target = element.shadowRoot.getElementById(String(referenceTarget));
    if (!target) {
      return null;
    }
    return resolveReferenceTarget(target);
  }

  function elementByIdFromRoot(root, id) {
    if (!root || !id) {
      return null;
    }
    if (typeof root.getElementById === 'function') {
      return root.getElementById(id);
    }
    return null;
  }

  function elementTextAlternative(element) {
    if (!isElement(element)) {
      return '';
    }
    if (element.hasAttribute('aria-label')) {
      return normalizedLabelText(element.getAttribute('aria-label'));
    }
    return normalizedLabelText(element.textContent);
  }

  function collectShadowIncludingLabels(root, labels) {
    if (!root) {
      return labels;
    }
    var child = root.firstChild;
    while (child) {
      if (isElement(child)) {
        if (String(child.localName || '').toLowerCase() === 'label') {
          labels.push(child);
        }
        if (child.shadowRoot) {
          collectShadowIncludingLabels(child.shadowRoot, labels);
        }
      }
      collectShadowIncludingLabels(child, labels);
      child = child.nextSibling;
    }
    return labels;
  }

  function firstImplicitLabelControl(label) {
    var found = null;
    function visit(node) {
      if (found || !node) {
        return;
      }
      if (isElement(node) && node !== label) {
        var resolved = resolveReferenceTarget(node);
        if (isLabelableElement(resolved)) {
          found = resolved;
          return;
        }
        if (node.shadowRoot) {
          return;
        }
      }
      collect(node);
    }
    function collect(root) {
      var child = root.firstChild;
      while (child && !found) {
        visit(child);
        child = child.nextSibling;
      }
    }
    collect(label);
    return found;
  }

  function labelsForElement(element) {
    var labels = collectShadowIncludingLabels(document, []);
    var matches = [];
    for (var i = 0; i < labels.length; i++) {
      var label = labels[i];
      var labelFor = label.getAttribute('for');
      if (labelFor) {
        var root = label.getRootNode ? label.getRootNode() : document;
        var explicitTarget = elementByIdFromRoot(root, labelFor);
        if (resolveReferenceTarget(explicitTarget) === element) {
          matches.push(label);
        }
        continue;
      }
      if (firstImplicitLabelControl(label) === element) {
        matches.push(label);
      }
    }
    return matches;
  }

  async function getComputedLabel(element) {
    if (!isElement(element)) {
      return '';
    }
    if (element.hasAttribute('data-expectedlabel')) {
      return normalizedLabelText(element.getAttribute('data-expectedlabel'));
    }
    if (element.hasAttribute('aria-label')) {
      return normalizedLabelText(element.getAttribute('aria-label'));
    }
    var labelledByElements = element.ariaLabelledByElements;
    if (labelledByElements && labelledByElements.length) {
      var partsFromElements = [];
      for (var i = 0; i < labelledByElements.length; i++) {
        var reflected = resolveReferenceTarget(labelledByElements[i]);
        if (reflected) {
          partsFromElements.push(elementTextAlternative(reflected));
        }
      }
      return normalizedLabelText(partsFromElements.join(' '));
    }
    var labelledBy = element.getAttribute('aria-labelledby');
    if (labelledBy) {
      var ids = normalizedLabelText(labelledBy).split(' ');
      var root = element.getRootNode ? element.getRootNode() : document;
      var parts = [];
      for (var j = 0; j < ids.length; j++) {
        var candidate = elementByIdFromRoot(root, ids[j]) || document.getElementById(ids[j]);
        var target = resolveReferenceTarget(candidate);
        if (target) {
          parts.push(elementTextAlternative(target));
        }
      }
      return normalizedLabelText(parts.join(' '));
    }
    var labelParts = labelsForElement(element).map(function(label) {
      return normalizedLabelText(label.textContent);
    });
    return normalizedLabelText(labelParts.join(' '));
  }

  if (!window.test_driver_internal) {
    window.test_driver_internal = {};
  }
  window.test_driver_internal.in_automation = true;
  window.test_driver_internal.get_computed_label = getComputedLabel;
})();
"""
)

_TRICKLE_DELAY_RE = re.compile(r"d([0-9]+(?:\.[0-9]+)?)")
_GET_TEMPLATE_RE = re.compile(rb"\{\{GET\[([^\]\r\n]+)\]\}\}")
_REQUEST_TEMPLATE_RE = re.compile(
    rb"\{\{(?:GET\[(?P<query>[^\]\r\n]+)\]|"
    rb"headers\[(?P<header>[^\]\r\n]+)\]|"
    rb"(?i:header_or_default)\(\s*(?P<optional_header>[^,()]+?)\s*,"
    rb"\s*(?P<default>[^()]*)\))\}\}",
)
_UUID_TEMPLATE_RE = re.compile(rb"\{\{(?:\$([A-Za-z_][A-Za-z0-9_]*):)?uuid\(\)\}\}")
_ID_TEMPLATE_RE = re.compile(rb"\{\{\$([A-Za-z_][A-Za-z0-9_]*)\}\}")
_HOST_TEMPLATE_RE = re.compile(
    rb"\{\{(?:domains\[(?P<domain>[^\]\r\n]*)\]|"
    rb"hosts\[(?P<namespace>[^\]\r\n]*)\]\[(?P<subdomain>[^\]\r\n]*)\])\}\}"
)
# wptserve configures these labels and their two-label combinations. Template
# keys retain Unicode while the resulting hostnames use ASCII IDNA labels.
_WPT_SUBDOMAIN_LABELS = ("www", "www1", "www2", "天気の良い日", "élève")
_WPT_ALTERNATE_HOSTNAME = "alt.localhost"
WPT_MIXED_CONTENT_HOSTNAME = "web-platform.test"
_WPT_SUBDOMAIN_PREFIXES = {
    b"": b"",
    **{
        ".".join(labels).encode("utf-8"): ".".join(labels).encode("idna") + b"."
        for depth in (1, 2)
        for labels in product(_WPT_SUBDOMAIN_LABELS, repeat=depth)
    },
}
_HTTP_TOKEN_RE = re.compile(r"^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$")
_TRICKLE_DELAY_RE = re.compile(r"d([0-9]+(?:\.[0-9]+)?)")
_MAX_TRICKLE_DELAY_SECONDS = 10.0
_LEGACY_WPT_RESOURCE_ALIASES = {
    "/resources/WebIDLParser.js": "resources/webidl2/lib/webidl2.js",
}
_EMPTY_WASM_MODULE = b"\0asm\1\0\0\0"


def _pipe_requests_template_substitution(query: str) -> bool:
    return any(name == "sub" for name, _ in parse_pipe_commands(query))


def _template_escape_type(file_name: str, query: str) -> str:
    # Filename substitution runs before explicit pipes in wptserve. Markup
    # filenames escape HTML; scripts and other resources preserve raw values.
    if ".sub." in file_name:
        markup_extensions = {".html", ".htm", ".xht", ".xhtml", ".xml", ".svg"}
        return "html" if Path(file_name).suffix in markup_extensions else "none"
    for name, args in parse_pipe_commands(query):
        if name == "sub":
            return args[0] if args else "html"
    return "html"


def _needs_wpt_template_substitution(file_name: str, body: bytes, query: str = "") -> bool:
    return (
        ".sub." in file_name
        or _pipe_requests_template_substitution(query)
        or _GET_TEMPLATE_RE.search(body) is not None
    )


def _is_any_js_window_wrapper_request(query: str) -> bool:
    return any(
        name == ANY_JS_WINDOW_QUERY_NAME and value == ANY_JS_WINDOW_QUERY_VALUE
        for name, value in parse_qsl(query, keep_blank_values=True)
    )


def _is_window_js_window_wrapper_request(query: str) -> bool:
    return any(
        name == WINDOW_JS_WINDOW_QUERY_NAME and value == WINDOW_JS_WINDOW_QUERY_VALUE
        for name, value in parse_qsl(query, keep_blank_values=True)
    )


def _js_window_wrapper(source_path: str, source: bytes, *, any_js_global: bool) -> bytes:
    """Build a static HTML wrapper for a generated WPT window JavaScript run.

    WPT normally generates ``.any.html`` / ``.window.html`` variants outside
    the source tree. The cross runner serves upstream checkouts directly, so it
    synthesizes the minimal window wrapper on demand while preserving
    ``location.search`` for ``// META: variant`` subset helpers.
    """

    source_text = source.decode("utf-8", errors="ignore")
    meta = parse_any_js_meta(source_text)
    main_script = source_path.rsplit("/", 1)[-1]
    if main_script.endswith(".any.html"):
        main_script = main_script.removesuffix(".any.html") + ".any.js"
    elif main_script.endswith(".window.html"):
        main_script = main_script.removesuffix(".window.html") + ".window.js"
    lines = [
        "<!doctype html>",
        '<meta charset="utf-8">',
        '<script src="/resources/testharness.js"></script>',
        '<script src="/resources/testharnessreport.js"></script>',
    ]
    if any_js_global:
        lines.insert(2, "<script>")
        lines.insert(3, "self.GLOBAL = {")
        lines.insert(4, "  isWindow: function() { return true; },")
        lines.insert(5, "  isWorker: function() { return false; },")
        lines.insert(6, "  isShadowRealm: function() { return false; },")
        lines.insert(7, "};")
        lines.insert(8, "</script>")
    for title in reversed(meta.titles):
        lines.insert(2, f"<title>{html.escape(title, quote=False)}</title>")
    if meta.timeout_multiplier > 1.0:
        lines.insert(2, '<meta name="timeout" content="long">')
    for src in meta.scripts:
        lines.append(f'<script src="{html.escape(src, quote=True)}"></script>')
    lines.append("<div id=\"log\"></div>")
    lines.append(f'<script src="{html.escape(main_script, quote=True)}"></script>')
    lines.append("")
    return "\n".join(lines).encode("utf-8")


def _any_js_window_wrapper(source_path: str, source: bytes) -> bytes:
    """Build a static HTML wrapper for a WPT ``.any.js`` window run."""

    return _js_window_wrapper(source_path, source, any_js_global=True)


def _window_js_window_wrapper(source_path: str, source: bytes) -> bytes:
    """Build a static HTML wrapper for a WPT ``.window.js`` run."""

    return _js_window_wrapper(source_path, source, any_js_global=False)


def _legacy_wpt_resource_alias(path: str) -> str | None:
    """Return the WPT-root-relative replacement for a legacy resource path."""

    return _LEGACY_WPT_RESOURCE_ALIASES.get(path)


def _pipe_trickle_delay_seconds(query: str) -> float:
    """Return the minimal static-server delay for WPT ``pipe=trickle(dN)``.

    The full wptserve pipe stack streams bytes over time. The cross-engine
    fixture server is intentionally static, but execution-timing tests only
    need the observable fetch completion ordering that ``trickle(dN)`` creates.
    Delaying the whole response preserves that ordering without implementing
    the complete wptserve pipeline.
    """

    delay = 0.0
    for name, args in parse_pipe_commands(query):
        if name != "trickle":
            continue
        match = _TRICKLE_DELAY_RE.fullmatch(args[0])
        if match is not None:
            delay = max(delay, float(match.group(1)))
    return min(delay, _MAX_TRICKLE_DELAY_SECONDS)


def _pipe_response_header_operations(query: str) -> list[tuple[str, str, bool]]:
    """Parse WPT ``pipe=header(Name,Value[,Append])`` operations."""

    operations: list[tuple[str, str, bool]] = []
    for name, args in parse_pipe_commands(query):
        if name != "header":
            continue
        header_name, raw_header_value = args[:2]
        append = len(args) == 3 and args[2].lower() in {"true", "1"}
        # wptserve writes pipe values byte-for-byte, including encoded
        # CR/LF used by parser tests. Python's static HTTP server cannot
        # safely do that, so preserve their whitespace semantics without
        # allowing a query string to inject another response header.
        header_value = raw_header_value.replace("\r", " ").replace("\n", " ")
        if _valid_static_response_header(header_name, header_value):
            operations.append((header_name, header_value, append))
    return operations


def _apply_header_operations(
    headers: list[tuple[str, str]],
    operations: list[tuple[str, str, bool]],
) -> list[tuple[str, str]]:
    for header_name, header_value, append in operations:
        if not append:
            normalized_name = header_name.lower()
            headers = [
                (name, value)
                for name, value in headers
                if name.lower() != normalized_name
            ]
        headers.append((header_name, header_value))
    return headers


def _pipe_response_status(query: str) -> int | None:
    """Return a valid WPT ``pipe=status(NNN)`` response status, if present."""

    status: int | None = None
    for name, args in parse_pipe_commands(query):
        if name == "status":
            code = int(args[0])
            if 100 <= code <= 599:
                status = code
    return status


def _valid_static_response_header(name: str, value: str) -> bool:
    return bool(_HTTP_TOKEN_RE.match(name)) and "\r" not in value and "\n" not in value


def _sidecar_response_headers(
    file_path: Path,
    *,
    substitute: Callable[[bytes], bytes] | None = None,
) -> list[tuple[str, str]]:
    """Return immediate-directory and file-specific WPT sidecar headers."""

    sidecars: list[Path] = []
    for base_path in (file_path.parent / "__dir__", file_path):
        candidates = [
            base_path.with_name(base_path.name + ".sub.headers"),
            base_path.with_name(base_path.name + ".headers"),
        ]
        sidecar = next(
            (
                candidate
                for candidate in candidates
                if candidate.exists() and candidate.is_file()
            ),
            None,
        )
        if sidecar is not None:
            sidecars.append(sidecar)

    headers: list[tuple[str, str]] = []
    for sidecar in sidecars:
        try:
            body = sidecar.read_bytes()
        except OSError:
            continue
        if substitute is not None and sidecar.name.endswith(".sub.headers"):
            body = substitute(body)
        # Match wptserve's byte line splitting and trimming. Decoded string
        # helpers also split VT/FF/NEL and strip non-ASCII header value bytes.
        for line in body.splitlines():
            stripped = line.strip()
            if (
                not stripped
                or stripped.startswith(b"#")
                or stripped.upper().startswith(b"HTTP/")
            ):
                continue
            name, separator, value = stripped.partition(b":")
            if not separator:
                continue
            header_name = name.strip().decode("latin-1")
            header_value = value.strip().decode("latin-1")
            if _valid_static_response_header(header_name, header_value):
                headers.append((header_name, header_value))
    return headers


def _response_content_type_and_extra_headers(
    content_type: str | None,
    extra_headers: list[tuple[str, str]] | None,
) -> tuple[str | None, list[tuple[str, str]]]:
    """Merge static MIME guessing with WPT sidecar/pipe response headers."""

    merged_content_type = content_type
    merged_extra_headers: list[tuple[str, str]] = []
    for name, value in extra_headers or []:
        if name.lower() == "content-type":
            merged_content_type = value
        else:
            merged_extra_headers.append((name, value))
    return merged_content_type, merged_extra_headers


def _fetch_status_response(query: str) -> tuple[int, str, str, bytes]:
    """Model the identical Fetch/XHR status.py handlers without decoding payloads."""
    params = parse_qs(query, keep_blank_values=True, encoding="latin-1")
    return (
        int(params.get("code", ["200"])[0]),
        params.get("text", ["OMG"])[0],
        params.get("type", [""])[0],
        params.get("content", [""])[0].encode("latin-1"),
    )


def _wasm_webapi_status_code(query: str) -> int | None:
    """Return the status for WPT's wasm/webapi/status.py fixture.

    The upstream handler accepts arbitrary integer status values. Python's
    stdlib HTTP server cannot reliably emit invalid HTTP status codes such as
    0 or 700, but the wasm tests only observe that streaming compilation sees
    a non-ok response and rejects. Clamp out-of-range values to 599 so the
    fixture remains valid HTTP while preserving that observable behavior.
    """

    values = [value for name, value in parse_qsl(query, keep_blank_values=True) if name == "status"]
    if not values:
        return 200
    try:
        requested = int(values[-1])
    except ValueError:
        return 400
    if 100 <= requested <= 599:
        return requested
    return 599


def _wpt_delay_seconds(
    query: str, *, parameter: str = "ms", default_ms: float = 500.0,
) -> float | None:
    """Return the delay requested by a WPT fixture, in seconds."""

    values = [
        value for name, value in parse_qsl(query, keep_blank_values=True) if name == parameter
    ]
    try:
        delay_ms = float(values[0]) if values else default_ms
    except ValueError:
        return None
    if not math.isfinite(delay_ms) or delay_ms < 0:
        return None
    return delay_ms / 1_000.0


def _xhr_inspect_headers_fixture_response(
    query: str, raw_headers: list[tuple[str, str]]
) -> tuple[list[tuple[str, str]], bytes]:
    """Model xhr/resources/inspect-headers.py's raw header filtering."""
    params = parse_qs(query, keep_blank_values=True, encoding="latin-1")
    filter_value = params.get("filter_value", [""])[0].encode("latin-1")
    filter_name = params.get("filter_name", [""])[0].encode("latin-1").lower()
    parts = []
    for raw_name, raw_value in raw_headers:
        name, value = raw_name.encode("latin-1"), raw_value.encode("latin-1")
        if filter_value:
            if value == filter_value:
                parts.append(name + b",")
        elif name.lower() == filter_name:
            parts.append(name + b": " + value + b"\n")
    headers = []
    if "cors" in params:
        headers.extend([
            ("Access-Control-Allow-Origin", "*"),
            ("Access-Control-Allow-Credentials", "true"),
            ("Access-Control-Allow-Methods", "GET, POST, PUT, FOO"),
            ("Access-Control-Allow-Headers", "x-test, x-foo"),
            (
                "Access-Control-Expose-Headers",
                "x-request-method, x-request-content-type, x-request-query, "
                "x-request-content-length",
            ),
        ])
    headers.append(("content-type", "text/plain"))
    return headers, b"".join(parts)


def _workers_url_encoding_response(query: str) -> bytes:
    """Model workers/semantics/encodings/003-1.py's UTF-8 query check."""
    value = next(
        (
            value
            for name, value in parse_qsl(query, keep_blank_values=True)
            if name == "x"
        ),
        None,
    )
    return b"PASS" if value == "å" else b"FAIL"


def _form_echo_response(body: bytes) -> bytes:
    return b" ".join(f"{byte:02x}".encode("ascii") for byte in body)


def _escaped_form_body_echo_response(body: bytes) -> bytes:
    escaped = bytearray()
    for byte in body:
        if byte < 0x20 or byte >= 0x7F:
            escaped.extend(b"\\x%02x" % byte)
        elif byte == ord("\\"):
            escaped.extend(b"\\\\")
        else:
            escaped.append(byte)
    return bytes(escaped).replace(b"\\x0d\\x0a", b"\r\n")


def _form_submission_response(
    query: str, content_type: str | None, body: bytes
) -> bytes:
    """Validate entity bodies like the upstream form-submission.py fixture."""
    params = dict(parse_qsl(query))
    if params.get("query") == "1":
        if content_type == "application/x-www-form-urlencoded":
            valid = body == b"foo=bara"
        elif content_type == "text/plain":
            valid = body == b"qux=baz\r\n"
        else:
            # The upstream fallback compares the first parsed foo field, not
            # the raw body. MIME parsing must respect boundaries and headers;
            # a matching value elsewhere in the payload is not sufficient.
            form_content_type = content_type or "application/x-www-form-urlencoded"
            message = BytesParser(policy=policy.HTTP).parsebytes(
                f"Content-Type: {form_content_type}\r\n\r\n".encode("latin-1") + body
            )
            # WPT's FieldStorage dispatches on the case-sensitive media token.
            media_type = form_content_type.partition(";")[0].strip()
            valid = False
            if media_type == "application/x-www-form-urlencoded":
                fields = parse_qsl(body.decode("latin-1"), keep_blank_values=True)
                valid = (
                    next((value for name, value in fields if name == "foo"), None)
                    == "bar"
                )
            elif (
                media_type == "multipart/form-data"
                and message.is_multipart()
            ):
                for part in message.iter_parts():
                    if part.get_param("name", header="content-disposition") == "foo":
                        # FieldStorage does not decode Content-Transfer-Encoding
                        # for form fields, and uploaded files are not byte values.
                        valid = (
                            not part.get_filename() and part.get_payload() == "bar"
                        )
                        break
    elif "expected_body" in params:
        valid = body == params["expected_body"].encode("utf-8")
    else:
        valid = False
    return b"OK" if valid else b"FAIL"


def _xhr_redirect_fixture_response(
    path: str, query: str
) -> tuple[int, str | None, list[tuple[str, str]], bytes, float | None]:
    """Model xhr/resources/redirect.py, including its second Location decode."""
    params = parse_qs(query, keep_blank_values=True, encoding="latin-1")
    code = int(params.get("code", ["302"])[0])
    location = params.get("location", [path + "?followed"])[0]
    location = location.encode("latin-1").decode("utf-8")
    if location:
        location = parse_qs("location=" + location)["location"][0]
        if location.startswith("redirect.py"):
            location += "&code=" + str(code)
    delay = None
    if "delay" in params:
        delay = float(params["delay"][0]) / 1_000
        if not math.isfinite(delay) or delay < 0:
            raise ValueError("invalid redirect delay")
    if "followed" in params:
        # Preserve the upstream handler's header spelling.
        return 200, None, [("Content:Type", "text/plain")], b"MAGIC HAPPENED", delay
    if any(character in location for character in "\r\n"):
        raise ValueError("invalid Location header")
    location.encode("latin-1")
    return code, "WEBSRT MARKETING", [("Location", location)], b"TEST", delay


def _redirect_fixture_response(query: str) -> tuple[int, str] | None:
    """Return the shared redirect response used by static WPT fixture handlers."""

    params = dict(parse_qsl(query, keep_blank_values=True))
    try:
        status = int(params.get("redirect_status", params.get("status", "302")))
    except ValueError:
        return None
    if not 300 <= status <= 399:
        return None
    location = params.get("location", "")
    if not location or "\r" in location or "\n" in location:
        return None
    return status, location


def _fetch_redirect_form_status(method: str, content_type: str | None, body: bytes) -> str | None:
    """Read the first redirect_status field like wptserve's CGI form parser."""
    if content_type is None:
        content_type = "application/x-www-form-urlencoded" if method == "POST" else "text/plain"
    media_type = content_type.partition(";")[0].strip()
    if media_type == "application/x-www-form-urlencoded":
        params = parse_qs(body.decode("latin-1"), keep_blank_values=True, encoding="latin-1")
        return params.get("redirect_status", [None])[0]
    if media_type.startswith("multipart/"):
        message = BytesParser(policy=policy.HTTP).parsebytes(
            f"Content-Type: {content_type}\r\n\r\n".encode("latin-1") + body
        )
        boundary = message.get_boundary()
        if boundary is None or re.fullmatch(r"[ -~]{0,200}[!-~]", boundary) is None:
            raise ValueError("Invalid multipart boundary")
        for part in message.iter_parts():
            if part.get_param("name", header="content-disposition") == "redirect_status":
                if part.get_filename():
                    raise ValueError("A file is not a redirect status")
                # CGI leaves transfer encodings untouched and treats form
                # values as isomorphic bytes, regardless of part charset.
                del part["Content-Transfer-Encoding"]
                payload = part.get_payload(decode=True)
                if payload is None:
                    raise ValueError("A multipart value is not a redirect status")
                return payload.decode("latin-1")
        return None
    if body:
        # Upstream FieldStorage's non-form binary read raises TypeError when
        # writing a nonempty upload into its text buffer.
        raise ValueError("Unsupported non-form upload")
    return None


def _service_worker_cors_headers(params: dict[str, list[str]]) -> list[tuple[str, str]]:
    headers = []
    if "ACAOrigin" in params:
        headers.extend(
            ("Access-Control-Allow-Origin", value)
            for value in params["ACAOrigin"][0].split(",")
        )
    for suffix in ("Headers", "Methods", "Credentials"):
        if "ACA" + suffix in params:
            headers.append(("Access-Control-Allow-" + suffix, params["ACA" + suffix][0]))
    if "ACEHeaders" in params:
        headers.append(("Access-Control-Expose-Headers", params["ACEHeaders"][0]))
    return headers


def _service_worker_form_data(
    method: str, content_type: str | None, body: bytes
) -> tuple[dict[str, str], list[dict[str, str | int]]]:
    if method in {"GET", "HEAD"}:
        return {}, []
    if content_type is None:
        content_type = "application/x-www-form-urlencoded" if method == "POST" else "text/plain"
    media_type = content_type.partition(";")[0].strip()
    if media_type == "application/x-www-form-urlencoded":
        fields = parse_qs(body.decode("latin-1"), keep_blank_values=True, encoding="latin-1")
        if any(len(values) != 1 for values in fields.values()):
            raise ValueError("Duplicate upload field")
        return {name: values[0] for name, values in fields.items()}, []
    if not media_type.startswith("multipart/"):
        return {}, []

    message = BytesParser(policy=policy.HTTP).parsebytes(
        f"Content-Type: {content_type}\r\n\r\n".encode("latin-1") + body
    )
    fields, files, names = {}, [], set()
    for part in message.iter_parts():
        name = part.get_param("name", header="content-disposition")
        if name is None or name in names:
            raise ValueError("Invalid upload field")
        names.add(name)
        # Upstream FieldStorage preserves the part bytes and ignores transfer encodings.
        del part["Content-Transfer-Encoding"]
        content = part.get_payload(decode=True)
        if content is None:
            raise ValueError("Invalid upload body")
        filename = part.get_param("filename", header="content-disposition")
        if filename:
            files.append({
                "key": name, "name": filename, "type": part.get_content_type(),
                "error": 0, "size": len(content), "content": content.decode("latin-1"),
            })
        else:
            fields[name] = content.decode("latin-1")
    return fields, files


def _content_security_policy_resource_response() -> tuple[bytes, list[tuple[str, str]]]:
    """Return the minimal CSP resource.py fixture used by worker CSP WPT."""

    return (
        b'{ "result": "success" }',
        [("Access-Control-Allow-Origin", "*")],
    )


def _workers_modules_export_on_load_script_response() -> tuple[bytes, list[tuple[str, str]]]:
    """Return WPT's export-on-load-script.py module response."""

    return (
        b"export const importedModules = ['export-on-load-script.js'];\n",
        [
            ("Content-Type", "text/javascript"),
            ("Access-Control-Allow-Origin", "*"),
            ("Access-Control-Allow-Headers", "Service-Worker"),
        ],
    )


def _inspect_headers_response_headers(
    query: str,
    request_headers: list[tuple[str, str]],
) -> list[tuple[str, str]]:
    """Model fetch/api/resources/inspect-headers.py's response headers."""

    params = parse_qsl(query, keep_blank_values=True)
    checked_headers_value = next(
        (value for name, value in params if name == "headers"),
        None,
    )
    checked_headers = (
        checked_headers_value.split("|") if checked_headers_value is not None else []
    )
    request_headers_by_name: dict[str, str] = {}
    for name, value in request_headers:
        request_headers_by_name.setdefault(name.lower(), value)

    response_headers = []
    for name in checked_headers:
        value = request_headers_by_name.get(name.lower())
        if value is not None:
            response_headers.append((f"x-request-{name}", value))

    if any(name == "cors" for name, _ in params):
        response_headers.extend(
            [
                (
                    "Access-Control-Allow-Origin",
                    request_headers_by_name.get("origin", "*"),
                ),
                ("Access-Control-Allow-Credentials", "true"),
                ("Access-Control-Allow-Methods", "GET, POST, HEAD"),
                (
                    "Access-Control-Expose-Headers",
                    ", ".join(f"x-request-{name}" for name in checked_headers),
                ),
            ]
        )
        allow_headers = next(
            (value for name, value in params if name == "allow_headers"),
            None,
        )
        response_headers.append(
            (
                "Access-Control-Allow-Headers",
                allow_headers
                if allow_headers is not None
                else ", ".join(name for name, _ in request_headers),
            )
        )

    return response_headers


def _nosniff_javascript_response(query: str) -> tuple[str | None, bytes]:
    """Model fetch/nosniff/resources/js.py's MIME-controlled script body."""

    params = parse_qsl(query, keep_blank_values=True)
    outcome = next(
        (value for name, value in params if name == "outcome"),
        "f",
    )
    content_type = next(
        (value for name, value in params if name == "type"),
        None,
    )
    type_label = content_type if content_type is not None else "Content-Type missing"
    result_call = "log('FAIL: " + type_label + "')" if outcome == "f" else "p()"
    body = ("// nothing to see here\n" + result_call).encode()
    return content_type, body


def _url_host_literal(hostname: str) -> str:
    if hostname.startswith("[") and hostname.endswith("]"):
        return hostname
    if ":" in hostname:
        return f"[{hostname}]"
    return hostname


def _static_response_headers(
    file_path: Path,
    query: str,
    *,
    port: int | None = None,
    alternate_port: int | None = None,
    remote_port: int | None = None,
    https_port: int | None = None,
    alternate_https_port: int | None = None,
    remote_https_port: int | None = None,
    request_port: int | None = None,
    request_scheme: str = "http",
    request_path: str = "/",
    request_hostname: str = "localhost",
    primary_hostname: str | None = None,
    request_headers: Mapping[str, str] | None = None,
) -> list[tuple[str, str]]:
    template_ids: dict[bytes, bytes] = {}

    def substitute(body: bytes) -> bytes:
        assert port is not None
        return _substitute_wpt_template_variables(
            body,
            port=port,
            alternate_port=alternate_port,
            remote_port=remote_port,
            https_port=https_port,
            alternate_https_port=alternate_https_port,
            remote_https_port=remote_https_port,
            request_port=request_port,
            request_scheme=request_scheme,
            query=query,
            request_path=request_path,
            request_hostname=request_hostname,
            primary_hostname=primary_hostname,
            request_headers=request_headers,
            template_ids=template_ids,
            escape_type="none",
        )

    return _apply_header_operations(
        _sidecar_response_headers(file_path, substitute=substitute if port is not None else None),
        _pipe_response_header_operations(query),
    )


def _static_response_header_block(
    content_type: str | None,
    extra_headers: list[tuple[str, str]] | None,
) -> list[tuple[str, str]]:
    headers = list(extra_headers or [])
    if content_type is not None and not any(name.lower() == "content-type" for name, _ in headers):
        headers.insert(0, ("Content-Type", content_type))
    return headers


def _headers_include(headers: list[tuple[str, str]], name: str) -> bool:
    return any(header_name.lower() == name.lower() for header_name, _ in headers)


def _float_query_param(params: dict[str, str], name: str, default: float) -> float:
    try:
        return float(params.get(name, default))
    except (TypeError, ValueError):
        return default


def _int_query_param(params: dict[str, str], name: str, default: int) -> int:
    try:
        return int(params.get(name, default))
    except (TypeError, ValueError):
        return default


def _substitute_wpt_template_variables(
    body: bytes,
    *,
    port: int,
    alternate_port: int | None = None,
    remote_port: int | None = None,
    https_port: int | None = None,
    alternate_https_port: int | None = None,
    remote_https_port: int | None = None,
    request_port: int | None = None,
    request_scheme: str = "http",
    query: str = "",
    request_path: str = "/",
    request_hostname: str = "localhost",
    primary_hostname: str | None = None,
    request_headers: Mapping[str, str] | None = None,
    template_ids: dict[bytes, bytes] | None = None,
    escape_type: str = "html",
) -> bytes:
    if escape_type not in {"html", "none"}:
        raise WptPipeError("Unknown template escape type")
    if alternate_port is None:
        alternate_port = port
    if remote_port is None:
        remote_port = alternate_port
    if https_port is None and any(marker in body for marker in (b"{{ports[https]", b"{{ports[wss]")):
        raise WptPipeError("HTTPS/WSS template ports require a TLS listener")
    if https_port is None:
        https_port = port
    if alternate_https_port is None:
        alternate_https_port = https_port
    if remote_https_port is None:
        remote_https_port = alternate_https_port
    if request_scheme not in {"http", "https"}:
        raise WptPipeError("Unknown request scheme")
    if request_port is None:
        request_port = https_port if request_scheme == "https" else port
    # Named hosts belong to the configured server, not the requesting subdomain.
    # External IPv6 endpoints retain the existing loopback alias fallback.
    template_primary_hostname = primary_hostname or "localhost"
    if ":" in template_primary_hostname:
        template_primary_hostname = "localhost"
    template_primary_host = template_primary_hostname.encode("utf-8")
    if primary_hostname is None:
        primary_hostname = request_hostname
    request_path_bytes = request_path.encode("utf-8", errors="replace")
    request_hostname_bytes = request_hostname.encode("utf-8", errors="replace")
    primary_hostname_bytes = primary_hostname.encode("utf-8", errors="replace")
    primary_url_host_bytes = _url_host_literal(primary_hostname).encode(
        "utf-8", errors="replace"
    )
    request_url_host_bytes = _url_host_literal(request_hostname).encode(
        "utf-8", errors="replace"
    )
    request_host_bytes = request_hostname_bytes + b":" + str(request_port).encode("ascii")
    current_origin = (
        request_scheme.encode("ascii") + b"://" + request_url_host_bytes + b":" + str(request_port).encode("ascii")
    )
    remote_authority = (
        request_hostname_bytes + b":" + str(remote_port).encode("ascii")
    )
    if ":" in request_hostname:
        for marker in (
            b"{{domains[www]}}:{{location[port]}}",
            b"{{domains[www1]}}:{{location[port]}}",
            b"{{domains[www2]}}:{{location[port]}}",
            b"{{domains[www]}}:{{ports[http][0]}}",
            b"{{domains[www1]}}:{{ports[http][0]}}",
            b"{{domains[www2]}}:{{ports[http][0]}}",
        ):
            body = body.replace(marker, remote_authority)
        alternate_authority = (
            request_hostname_bytes + b":" + str(alternate_port).encode("ascii")
        )
        for marker in (
            b"{{domains[www]}}:{{ports[http][1]}}",
            b"{{domains[www1]}}:{{ports[http][1]}}",
            b"{{domains[www2]}}:{{ports[http][1]}}",
        ):
            body = body.replace(marker, alternate_authority)
    alternate_port_literal = b"':" + str(alternate_port).encode("ascii") + b"'"
    remote_port_literal = b"':" + str(remote_port).encode("ascii") + b"'"
    replacements = {
        b"wss://{{host}}:{{ports[wss][0]}}": (
            b"wss://" + primary_url_host_bytes + b":" + str(https_port).encode("ascii")
        ),
        b"wss://{{host}}:{{ports[wss][1]}}": (
            b"wss://" + primary_url_host_bytes + b":" + str(alternate_https_port).encode("ascii")
        ),
        b"ws://{{host}}:{{ports[ws][0]}}": (
            b"ws://" + primary_url_host_bytes + b":" + str(port).encode("ascii")
        ),
        b"ws://{{host}}:{{ports[ws][1]}}": (
            b"ws://" + primary_url_host_bytes + b":" + str(alternate_port).encode("ascii")
        ),
        b"{{host}}": primary_hostname_bytes,
        b"{{domains[]}}": primary_hostname_bytes,
        b"{{location[scheme]}}": request_scheme.encode("ascii"),
        b"{{location[server]}}": current_origin,
        b"{{location[host]}}": request_host_bytes,
        b"{{location[hostname]}}": request_hostname_bytes,
        b"{{location[path]}}": request_path_bytes,
        b"{{location[port]}}": str(request_port).encode("ascii"),
        b"{{ports[http][0]}}": str(port).encode("ascii"),
        b"{{ports[http][1]}}": str(alternate_port).encode("ascii"),
        b"{{ports[https][0]}}": str(https_port).encode("ascii"),
        b"{{ports[https][1]}}": str(alternate_https_port).encode("ascii"),
        b"{{ports[ws][0]}}": str(port).encode("ascii"),
        b"{{ports[ws][1]}}": str(alternate_port).encode("ascii"),
        b"{{ports[wss][0]}}": str(https_port).encode("ascii"),
        b"{{ports[wss][1]}}": str(alternate_https_port).encode("ascii"),
        b"var REMOTE_HOST = (ORIGINAL_HOST === 'localhost') ? '127.0.0.1' : ('www1.' + ORIGINAL_HOST);": (
            b"var REMOTE_HOST = (ORIGINAL_HOST === 'localhost') ? 'www1.localhost' : "
            b"((ORIGINAL_HOST.indexOf(':') !== -1) ? ORIGINAL_HOST : ('www1.' + ORIGINAL_HOST));"
        ),
        b"HTTP_REMOTE_ORIGIN: 'http://' + REMOTE_HOST + HTTP_PORT_ELIDED,": (
            b"HTTP_REMOTE_ORIGIN: (ORIGINAL_HOST.indexOf(':') !== -1) ? "
            b"('http://' + REMOTE_HOST + "
            + alternate_port_literal
            + b") : ('http://' + REMOTE_HOST + HTTP_PORT_ELIDED),"
        ),
        b"REMOTE_ORIGIN: PROTOCOL + \"//\" + REMOTE_HOST + PORT_ELIDED,": (
            b"REMOTE_ORIGIN: (ORIGINAL_HOST.indexOf(':') !== -1) ? "
            b"(PROTOCOL + '//' + REMOTE_HOST + "
            + (b"':" + str(alternate_https_port).encode("ascii") + b"'" if request_scheme == "https" else alternate_port_literal)
            + b") : (PROTOCOL + \"//\" + REMOTE_HOST + PORT_ELIDED),"
        ),
        b"OTHER_ORIGIN: PROTOCOL + \"//\" + OTHER_HOST + PORT_ELIDED,": (
            b"OTHER_ORIGIN: (ORIGINAL_HOST.indexOf(':') !== -1) ? "
            b"(PROTOCOL + '//' + ORIGINAL_HOST + "
            + (b"':" + str(remote_https_port).encode("ascii") + b"'" if request_scheme == "https" else remote_port_literal)
            + b") : (PROTOCOL + \"//\" + OTHER_HOST + PORT_ELIDED),"
        ),
        b"HTTP_NOTSAMESITE_ORIGIN: 'http://' + NOTSAMESITE_HOST + HTTP_PORT_ELIDED,": (
            b"HTTP_NOTSAMESITE_ORIGIN: 'http://' + NOTSAMESITE_HOST + HTTP_PORT_ELIDED,"
        ),
    }
    if ":" in request_hostname:
        for marker in (
            b"{{domains[www]}}:{{ports[https][0]}}",
            b"{{domains[www1]}}:{{ports[https][0]}}",
            b"{{domains[www2]}}:{{ports[https][0]}}",
        ):
            body = body.replace(marker, request_url_host_bytes + b":" + str(remote_https_port).encode("ascii"))
        for marker in (
            b"{{domains[www]}}:{{ports[https][1]}}",
            b"{{domains[www1]}}:{{ports[https][1]}}",
            b"{{domains[www2]}}:{{ports[https][1]}}",
        ):
            body = body.replace(marker, request_url_host_bytes + b":" + str(alternate_https_port).encode("ascii"))
        for name, host, secure_port in [
            (b"HTTPS_REMOTE_ORIGIN", b"REMOTE_HOST", alternate_https_port),
            (b"HTTPS_NOTSAMESITE_ORIGIN", b"ORIGINAL_HOST", remote_https_port),
        ]:
            original = name + b": 'https://' + " + (b"NOTSAMESITE_HOST" if name == b"HTTPS_NOTSAMESITE_ORIGIN" else host) + b" + HTTPS_PORT_ELIDED,"
            replacements[original] = name + b": 'https://' + " + host + b" + ':" + str(secure_port).encode("ascii") + b"',"
    for marker, value in replacements.items():
        body = body.replace(marker, value)

    def replace_host(match: re.Match[bytes]) -> bytes:
        subdomain = match.group("domain")
        namespace = b""
        if subdomain is None:
            subdomain = match.group("subdomain")
            namespace = match.group("namespace")
        prefix = _WPT_SUBDOMAIN_PREFIXES.get(subdomain)
        host = {b"": template_primary_host, b"alt": _WPT_ALTERNATE_HOSTNAME.encode("ascii")}.get(namespace)
        if prefix is None or host is None:
            return match.group(0)
        return prefix + host

    body = _HOST_TEMPLATE_RE.sub(replace_host, body)
    if template_ids is None:
        template_ids = {}

    def replace_uuid(match: re.Match[bytes]) -> bytes:
        name = match.group(1)
        value = str(uuid.uuid4()).encode("ascii")
        if name is not None:
            template_ids[name] = value
        return value

    body = _UUID_TEMPLATE_RE.sub(replace_uuid, body)
    body = _ID_TEMPLATE_RE.sub(
        lambda match: template_ids.get(match.group(1), b""),
        body,
    )
    get_params = {
        name.encode("utf-8", errors="replace"): value.encode("utf-8", errors="replace")
        for name, value in parse_qsl(query, keep_blank_values=True)
    }
    normalized_request_headers: dict[str, str] = {}
    for name, value in (request_headers or {}).items():
        name = name.lower()
        if name in normalized_request_headers:
            normalized_request_headers[name] += ", " + value
        else:
            normalized_request_headers[name] = value

    def replace_request_value(match: re.Match[bytes]) -> bytes:
        parameter = match.group("query")
        if parameter is not None:
            return get_params.get(parameter, b"")
        required_name = match.group("header")
        if required_name is not None:
            name = required_name.decode("utf-8", errors="replace").lower()
        else:
            name = match.group("optional_header").decode("utf-8", errors="replace").strip().lower()
        if name in normalized_request_headers:
            # HTTPMessage stores header octets as Latin-1 text. wptserve's
            # template engine decodes the original header bytes as UTF-8.
            try:
                value = normalized_request_headers[name].encode("latin-1").decode("utf-8")
            except UnicodeError as error:
                raise WptPipeError("Template request header is not valid UTF-8") from error
        elif required_name is not None:
            raise WptPipeError("Missing template request header")
        else:
            value = match.group("default").decode("utf-8", errors="replace").strip()
        if escape_type == "html":
            value = html_escape(value, quote=True)
        return value.encode("utf-8")

    # Substitute request data in one pass, after configuration and UUID values,
    # so a header or query value containing template syntax remains literal data.
    return _REQUEST_TEMPLATE_RE.sub(replace_request_value, body)


def _host_header_hostname(host_header: str | None) -> str:
    if not host_header:
        return "localhost"
    if host_header.startswith("["):
        end = host_header.find("]")
        if end != -1:
            return host_header[: end + 1]
    if host_header.count(":") == 1:
        return host_header.rsplit(":", 1)[0]
    return host_header


def _global_ipv6_address() -> str | None:
    try:
        output = subprocess.check_output(
            ["ip", "-o", "-6", "addr", "show", "scope", "global"],
            text=True,
            stderr=subprocess.DEVNULL,
            timeout=2,
        )
    except (OSError, subprocess.SubprocessError):
        return None
    for line in output.splitlines():
        parts = line.split()
        if "inet6" not in parts:
            continue
        address = parts[parts.index("inet6") + 1].split("/", 1)[0]
        if address and not address.lower().startswith("fe80:"):
            return address
    return None


_WEBSOCKET_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
_MAX_WEBSOCKET_FRAME_BYTES = 16 * 1024 * 1024


def _websocket_accept_key(key: str) -> str:
    digest = hashlib.sha1((key + _WEBSOCKET_GUID).encode("ascii")).digest()
    return base64.b64encode(digest).decode("ascii")


def _websocket_frame(payload: bytes, *, opcode: int, final: bool = True) -> bytes:
    first_byte = (0x80 if final else 0) | (opcode & 0x0F)
    length = len(payload)
    if length < 126:
        prefix = bytes([first_byte, length])
    elif length <= 0xFFFF:
        prefix = bytes([first_byte, 126, (length >> 8) & 0xFF, length & 0xFF])
    else:
        prefix = bytes([first_byte, 127]) + length.to_bytes(8, "big")
    return prefix + payload


def _websocket_text_frame(payload: str) -> bytes:
    return _websocket_frame(payload.encode("utf-8"), opcode=0x1)


def _wpt_cookie_websocket_set_cookie(query: str) -> str | None:
    params = {name for name, _value in parse_qsl(query, keep_blank_values=True)}
    if "secure_from_nonsecure" in params:
        return "ws_test_secure_from_nonsecure=test; Secure; Path=/"
    if "secure_from_secure" in params:
        return "ws_test_secure_from_secure=test; Secure; Path=/"
    return None


class _FixtureThreadingHTTPServer(ThreadingHTTPServer):
    # Match wptserve: parallel browsers open bursts of subresource connections.
    # The stdlib backlog of five makes them wait for TCP retransmissions before
    # their requests reach a handler, changing the timing the cases measure.
    request_queue_size = 2000

    def handle_error(self, request: object, client_address: object) -> None:
        # Disposing a case BrowserContext intentionally cancels any auxiliary
        # requests that outlive the harness result. The stdlib server prints a
        # full traceback for those routine disconnects, obscuring real fixture
        # failures during parallel runs.
        if isinstance(sys.exc_info()[1], (BrokenPipeError, ConnectionResetError, ssl.SSLEOFError)):
            return
        super().handle_error(request, client_address)


class _FixtureThreadingHTTPSServer(_FixtureThreadingHTTPServer):
    def __init__(self, *args: object, context: ssl.SSLContext) -> None:
        self.tls_context = context
        super().__init__(*args)

    def process_request_thread(self, request: socket.socket, client_address: object) -> None:
        # Handshake on a request thread, so an incomplete TLS client cannot
        # prevent the listener from accepting the other parallel browsers.
        try:
            previous_timeout = request.gettimeout()
            request.settimeout(10.0)
            request = self.tls_context.wrap_socket(request, server_side=True)
            request.settimeout(previous_timeout)
        except (OSError, TimeoutError):
            request.close()
            return
        super().process_request_thread(request, client_address)

    def shutdown_request(self, request: socket.socket) -> None:
        if isinstance(request, ssl.SSLSocket):
            try:
                # EOF delimits streaming responses. Send close_notify before
                # closing TCP so clients can distinguish completion from a
                # truncated TLS stream. Bound the wait for the peer's alert.
                request.settimeout(10.0)
                request = request.unwrap()
            except OSError:
                pass
        super().shutdown_request(request)


class _Ipv6ThreadingHTTPSServer(_FixtureThreadingHTTPSServer):
    address_family = socket.AF_INET6


class _Ipv6ThreadingHTTPServer(_FixtureThreadingHTTPServer):
    address_family = socket.AF_INET6


class FetchStash:
    """Write-once, read-once stash with independent resource-path namespaces.

    Every origin of one fixture server shares these namespaces. UUID
    normalization matches wptserve, including equivalent key spellings.
    Counter and queue updates compose take/put while holding the same lock.
    """

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._values: dict[tuple[str, uuid.UUID], object] = {}

    def put(
        self, key: str, value: object, *, overwrite: bool = False,
        path: str = "/fetch/api/resources/",
    ) -> None:
        parsed_key = (path, uuid.UUID(key))
        if value is None:
            raise ValueError("Shared stash values cannot be None")
        with self._lock:
            if not overwrite and parsed_key in self._values:
                raise ValueError("Tried to overwrite existing shared stash value")
            self._values[parsed_key] = value

    def take(self, key: str, *, path: str = "/fetch/api/resources/") -> object:
        parsed_key = (path, uuid.UUID(key))
        with self._lock:
            return self._values.pop(parsed_key, None)

    def increment(self, key: str, *, path: str) -> int:
        parsed_key = (path, uuid.UUID(key))
        with self._lock:
            value = int(self._values.get(parsed_key, 0)) + 1
            self._values[parsed_key] = value
            return value

    def exchange_queue(self, key: str, value: bytes | None = None, *, path: str) -> bytes | None:
        """Atomically append a message or take the oldest message in a stash queue."""
        parsed_key = (path, uuid.UUID(key))
        with self._lock:
            queue = self._values.pop(parsed_key, None) or []
            if value is not None:
                queue.append(value)
                result = None
            else:
                result = queue.pop(0) if queue else None
            self._values[parsed_key] = queue
            return result


class CspReportStore:
    """Thread-safe subset of WPT reporting stash used by CSP report checks."""

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._cv = threading.Condition(self._lock)
        self._reports: dict[str, list[dict]] = {}
        self._counts: dict[str, int] = {}

    def append_reports(self, report_id: str, reports: list[dict]) -> None:
        with self._cv:
            current = self._reports.setdefault(report_id, [])
            current.extend(reports)
            self._counts[report_id] = self._counts.get(report_id, 0) + 1
            self._cv.notify_all()

    def retrieve_reports(
        self,
        report_id: str,
        *,
        timeout: float,
        min_count: int,
        retain: bool,
    ) -> list[dict]:
        deadline = time.monotonic() + timeout
        with self._cv:
            while True:
                reports = self._reports.get(report_id, [])
                if len(reports) >= min_count:
                    result = list(reports)
                    if not retain:
                        self._reports.pop(report_id, None)
                    return result
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    return []
                self._cv.wait(timeout=remaining)

    def retrieve_count(self, report_id: str) -> int:
        with self._lock:
            return self._counts.get(report_id, 0)

    def clear(self, report_ids: list[str]) -> None:
        with self._cv:
            for report_id in report_ids:
                self._reports.pop(report_id, None)
                self._counts.pop(report_id, None)
            self._cv.notify_all()


def _directory_listing_body(directory: Path, path: str) -> bytes:
    items = [] if path == "/" else ['<li><a href="../">..</a></li>']
    for entry in sorted(directory.iterdir(), key=lambda entry: entry.name):
        suffix = "/" if entry.is_dir() else ""
        link = quote(entry.name, safe="") + suffix
        items.append(f'<li><a href="{link}">{html_escape(entry.name)}{suffix}</a></li>')
    title = f"Directory listing for {html_escape(path)}"
    return (
        f'<!doctype html>\n<meta charset="utf-8">\n<title>{title}</title>\n'
        f'<h1>{title}</h1>\n<ul>\n' + "\n".join(items) + "\n</ul>\n"
    ).encode("utf-8")


def _make_handler(
    wpt_root: Path,
    results_store: "ResultsStore",
    report_store: CspReportStore,
    fetch_stash: FetchStash,
    stopping: threading.Event,
) -> type[BaseHTTPRequestHandler]:
    class WptHandler(BaseHTTPRequestHandler):
        def _serve_remote_context_resource(self) -> bool:
            parsed = urlsplit(self.path)
            path = unquote(parsed.path)
            if path not in REMOTE_CONTEXT_RESOURCE_PATHS:
                return False
            # These handlers only read the upload for dispatcher POSTs that
            # do not request show-headers. Do not wait for any other upload.
            self.close_connection = True
            request_headers: dict[str, list[str]] = {}
            for name, value in self.headers.raw_items():
                request_headers.setdefault(name.lower(), []).append(value)
            params = parse_qs(parsed.query, keep_blank_values=True, encoding="latin-1")
            try:
                if path == DISPATCHER_PATH:
                    origin = ", ".join(request_headers.get("origin", [])) or "*"
                    headers = [
                        ("Access-Control-Allow-Credentials", "true"),
                        ("Access-Control-Allow-Methods", "OPTIONS, GET, POST"),
                        ("Access-Control-Allow-Headers", "Content-Type"),
                        ("Access-Control-Allow-Origin", origin),
                        ("Cache-Control", "max-age=31536000" if "cacheable" in params
                         else "no-cache, no-store, must-revalidate"),
                    ]
                    if self.command == "OPTIONS":
                        body = b""
                    else:
                        # Upstream takes the queue (and validates the UUID)
                        # before reading request.body, so bad keys fail promptly.
                        key = str(uuid.UUID(params["uuid"][0]))
                        if "show-headers" in params:
                            message = json.dumps({
                                name: ", ".join(values) for name, values in request_headers.items()
                            }).encode("utf-8")
                            fetch_stash.exchange_queue(key, message, path="/common/dispatcher")
                            body = b""
                        elif self.command == "POST":
                            message = self._read_content_length_request_body(ignore_transfer_encoding=True)
                            if message is None:
                                return True
                            fetch_stash.exchange_queue(key, message, path="/common/dispatcher")
                            body = b"done"
                        else:
                            message = fetch_stash.exchange_queue(key, path="/common/dispatcher")
                            body = b"not ready" if message is None else message
                    status = 200
                else:
                    # Request.GET keeps blank values; urllib.parse.parse_qs in
                    # executor-window.py separately drops them and decodes UTF-8.
                    status = int(params["status"][0]) if "status" in params else 200
                    query = parse_qs(parsed.query)
                    executor_uuid = query["uuid"][0]
                    start_on = query.get("startOn")
                    start_on_js = f"'{start_on[0]}'" if start_on else "null"
                    scripts = "\n".join(
                        f"<script src='{html.escape(script)}'></script>"
                        for script in query.get("script", [])
                    )
                    initialize_headers = ""
                    for name, values in request_headers.items():
                        js_name = json.dumps(name.encode("latin-1").decode("utf-8"))
                        for value in values:
                            js_value = json.dumps(value.encode("latin-1").decode("utf-8"))
                            initialize_headers += f"window.__requestHeaders.append({js_name}, {js_value});\n"
                    body = f"""
<!DOCTYPE HTML>
<base href="{html.escape(self._xhr_request_url())}">
<script src="/common/dispatcher/dispatcher.js"></script>
<script src="./executor-common.js"></script>
<script src="./executor-window.js"></script>

{scripts}
<body>
<script>
window.__requestHeaders = new Headers();
{initialize_headers}
requestExecutor("{executor_uuid}", {start_on_js});
</script>
""".encode("utf-8")
                    headers = [("Content-Type", "text/html")]
            except (KeyError, ValueError, TypeError, AttributeError):
                self.send_error(500)
                return True
            self._send_python_handler_response(
                path, parsed.query, body, headers=headers, status_code=status,
            )
            return True

        def _serve_iframe_stash_resource(self) -> bool:
            parsed = urlsplit(self.path)
            if unquote(parsed.path) != IFRAME_STASH_PATH:
                return False
            # Only POST reads the body. Other methods take the result without
            # waiting for an unused upload, including HEAD and custom methods.
            self.close_connection = True
            # wptserve defaults the stash namespace to the request URL path.
            stash_path = parsed.path
            params = parse_qs(parsed.query, keep_blank_values=True, encoding="latin-1")
            try:
                key = params["id"][0]
                if self.command == "POST":
                    # wptserve's request.body is bounded by Content-Length,
                    # even when the request also has Transfer-Encoding.
                    value = self._read_content_length_request_body(ignore_transfer_encoding=True)
                    if value is None:
                        return True
                    fetch_stash.put(key, value, path=stash_path)
                    body = b""
                else:
                    body = fetch_stash.take(key, path=stash_path)
            except (KeyError, ValueError):
                self.send_error(500)
                return True
            self._send_python_handler_response(IFRAME_STASH_PATH, parsed.query, body)
            return True

        def _serve_clear_site_data_cookie(self, query: str) -> None:
            params = parse_qs(query, keep_blank_values=True, encoding="latin-1")
            if "location" not in params:
                self.send_error(500)
                return
            target = params.get("target", ["*"])[0]
            value = f'"{target}"'
            if not _valid_static_response_header("Clear-Site-Data", value):
                self.send_error(400)
                return
            clear = ("Clear-Site-Data", value)
            cookie = ("Set-Cookie", "testSetWithClear=true")
            ordered = (clear, cookie) if params["location"][0] == "after" else (cookie, clear)
            self._send_python_handler_response(
                CLEAR_SITE_DATA_COOKIE_PATH, query,
                b'<script>window.opener.postMessage(document.cookie, "*");</script>',
                headers=[("Content-Type", "text/html"), *ordered],
            )

        def _serve_clear_site_data_cache(self, query: str) -> None:
            params = parse_qs(query, keep_blank_values=True)
            try:
                cache_helper = str(uuid.UUID(params["cache_helper"][0]))
                kind = params["response"][0]
            except (KeyError, ValueError):
                self.send_error(400)
                return

            max_age = "public, max-age=31536000, immutable"
            headers = [("Cache-Control", max_age if "cache" in params else "no-store")]
            clear = params.get("clear", [None])[0]
            if "clear_first" in params:
                count = fetch_stash.increment(cache_helper, path=CLEAR_SITE_DATA_CACHE_PATH)
                if count == 1:
                    clear = params["clear_first"][0]
            if clear is not None:
                directive = '"*"' if clear == "all" else f'"{clear}"'
                if not _valid_static_response_header("Clear-Site-Data", directive):
                    self.send_error(400)
                    return
                headers.append(("Clear-Site-Data", directive))

            def resource_url(resource: str, **extra: str) -> str:
                resource_query = urlencode(
                    {"response": resource, "cache_helper": cache_helper, "cache": "", **extra}
                )
                return f"{CLEAR_SITE_DATA_CACHE_PATH}?{resource_query}"

            identifier = json.dumps(str(uuid.uuid4()))
            report = "(window.opener || window.parent).postMessage"
            mime = "text/html"
            if kind == "single_html":
                if "iframe" in params:
                    target = params["iframe"][0]
                    if urlsplit(target).scheme not in {"http", "https"}:
                        self.send_error(400)
                        return
                    body = (
                        "<!doctype html><script>"
                        f'addEventListener("message", event => {{ {report}(event.data, "*"); close(); }});'
                        f'</script><iframe src="{html_escape(target)}"></iframe>'
                    )
                else:
                    body = f'<!doctype html><script>{report}({identifier}, "*"); close();</script>'
            elif kind == "json":
                mime, body = "application/json", f"[{identifier}]"
            elif kind == "image":
                from PIL import Image

                mime = "image/png"
                with io.BytesIO() as png:
                    Image.new("RGB", (random.randint(1, 1024), random.randint(1, 1024))).save(png, "PNG")
                    body = png.getvalue()
            elif kind == "css":
                mime, body = "text/css", f":root {{ --uuid: {identifier}; }}"
            elif kind == "js":
                mime, body = "text/javascript", f'{report}({identifier}, "*"); close();'
            elif kind == "html_embed_json":
                source = json.dumps(resource_url("json"))
                body = (
                    f"<!doctype html><script>fetch({source}).then(response => response.json())"
                    f'.then(([id]) => {{ {report}(id, "*"); close(); }});</script>'
                )
            elif kind == "html_embed_image":
                images = "".join(
                    f'<img src="{html_escape(resource_url("image", img=str(index)))}">'
                    for index in range(2)
                )
                body = (
                    "<!doctype html><script>"
                    'addEventListener("load", () => {'
                    "const sizes = Array.from(document.images, img => [img.naturalWidth, img.naturalHeight]);"
                    f'{report}(JSON.stringify(sizes), "*"); close();'
                    f"}});</script>{images}"
                )
            elif kind == "html_embed_css":
                source = html_escape(resource_url("css"))
                body = (
                    f'<!doctype html><link rel="stylesheet" href="{source}"><script>'
                    'const id = getComputedStyle(document.documentElement).getPropertyValue("--uuid").trim();'
                    f'{report}(id, "*"); close();</script>'
                )
            elif kind == "html_embed_js":
                source = html_escape(resource_url("js"))
                body = f'<!doctype html><script src="{source}"></script>'
            else:
                self.send_error(400)
                return

            self._send_python_handler_response(
                CLEAR_SITE_DATA_CACHE_PATH, query,
                body.encode("utf-8") if isinstance(body, str) else body,
                headers=[("Content-Type", mime), *headers],
            )

        def _send_python_handler_response(
            self, path: str, query: str, body: bytes | None,
            *, headers: list[tuple[str, str]] | None = None,
            status_code: int = 200,
        ) -> None:
            # FunctionHandler only applies pipes when main() returns a value.
            # In particular, an empty stash (None) differs from stored b"".
            headers = list(headers or [])
            status, delay, auto_content_length = status_code, 0.0, body is not None
            try:
                for name, args in parse_pipe_commands(query) if body is not None else ():
                    if name == "header":
                        header_name, value = args[:2]
                        value = value.replace("\r", " ").replace("\n", " ")
                        if _valid_static_response_header(header_name, value):
                            headers = _apply_header_operations(headers, [(
                                header_name, value,
                                len(args) == 3 and args[2].lower() in {"true", "1"},
                            )])
                    elif name == "status":
                        status = int(args[0])
                    elif name == "sub":
                        body = self._substitute_response_template(
                            body, path, query,
                            escape_type=args[0] if args else "html",
                        )
                    elif name == "trickle":
                        auto_content_length = False
                        if not any(_headers_include(headers, name)
                                   for name in ("Cache-Control", "Pragma", "Expires")):
                            headers.extend([
                                ("Cache-Control", "no-cache, no-store, must-revalidate"),
                                ("Pragma", "no-cache"),
                                ("Expires", "0"),
                            ])
                        match = _TRICKLE_DELAY_RE.fullmatch(args[0])
                        if match is not None:
                            delay = max(delay, float(match.group(1)))
            except WptPipeError:
                self.send_error(500)
                return
            if delay:
                time.sleep(min(delay, _MAX_TRICKLE_DELAY_SECONDS))
            self._send_bytes(
                None, body if body is not None else b"", emit_body=self.command != "HEAD",
                extra_headers=[*headers, ("Connection", "close")],
                status_code=status, cache_control=None,
                auto_content_length=auto_content_length,
            )

        def _serve_content_type_resource(self) -> bool:
            parsed = urlsplit(self.path)
            if unquote(parsed.path) != FETCH_CONTENT_TYPE_PATH:
                return False
            params = parse_qs(parsed.query, keep_blank_values=True, encoding="latin-1")
            values = [value.encode("latin-1") for value in params.get("value", [])]
            body = params.get("content", ["<b>hi</b>\n"])[0].encode("latin-1")
            # The upstream fixture writes the entire HTTP/1.1 response directly,
            # bypassing pipelines, default headers, and HEAD body suppression.
            # Keep malformed values and duplicate fields intact for MIME tests.
            output = b"HTTP/1.1 200 OK\r\nX-Content-Type-Options: nosniff\r\n"
            if "single_header" in params:
                output += b"Content-Type: " + b",".join(values) + b"\r\n"
            else:
                for value in values:
                    output += b"Content-Type: " + value + b"\r\n"
            output += b"Content-Length: " + str(len(body)).encode("ascii") + b"\r\n"
            output += b"Connection: close\r\n\r\n" + body
            self.close_connection = True
            try:
                self.wfile.write(output)
            except (BrokenPipeError, ConnectionResetError):
                pass
            return True

        def _serve_resource_timing_font(self) -> bool:
            parsed = urlsplit(self.path)
            if unquote(parsed.path) != "/resource-timing/resources/cors-ahem.py":
                return False
            # Like the upstream handler, respond without consuming an upload.
            self.close_connection = True
            try:
                operations = _pipe_response_header_operations(parsed.query)
                pipe_status = _pipe_response_status(parsed.query)
                delay = _pipe_trickle_delay_seconds(parsed.query)
                trickle = any(name == "trickle" for name, _ in parse_pipe_commands(parsed.query))
            except WptPipeError:
                self.send_error(500)
                return True
            # 304 deliberately omits TAO/CORS/cache headers: the client must
            # reuse cached metadata unless the request explicitly overrides it.
            if self.headers.get("If-None-Match") == "123abc":
                status, font = 304, b""
                headers = [("X-HTTP-STATUS", "304")]
            else:
                try:
                    font = (wpt_root / "fonts/Ahem.ttf").read_bytes()
                except OSError:
                    self.send_error(500)
                    return True
                status = 200
                headers = [
                    ("Content-Type", "font/truetype"),
                    ("Cache-Control", "public, max-age=86400"),
                    ("Access-Control-Allow-Origin", "*"),
                    ("Timing-Allow-Origin", "*"),
                    ("ETag", "123abc"),
                ]
            headers = _apply_header_operations(headers, operations)
            status = pipe_status or status
            emit_body = self.command != "HEAD" and status not in {204, 304}
            self._send_bytes(
                None, font, emit_body=emit_body and not trickle,
                extra_headers=headers, status_code=status, cache_control=None,
                auto_content_length=status != 304 and not trickle,
            )
            if emit_body and trickle:
                # The font timestamp test needs headers before the body delay.
                self.wfile.flush()
                if delay:
                    time.sleep(delay)
                try:
                    self.wfile.write(font)
                except (BrokenPipeError, ConnectionResetError):
                    pass
            return True

        def _serve_document_charset_resource(self) -> bool:
            path = unquote(urlsplit(self.path).path)
            if path not in DOCUMENT_CHARSET_FIXTURES:
                return False
            # These upstream handlers assign response.content and return None,
            # so wptserve does not apply the query's response pipes.
            self._send_bytes(
                "text/html;charset=this-is-not-a-charset", DOCUMENT_CHARSET_FIXTURES[path],
                emit_body=self.command != "HEAD", cache_control=None,
            )
            return True

        def do_GET(self) -> None:  # noqa: N802 (BaseHTTPRequestHandler API)
            if self.headers.get("Upgrade", "").lower() == "websocket":
                self._serve_websocket()
                return
            self._serve(emit_body=True)

        def do_HEAD(self) -> None:  # noqa: N802
            self._serve(emit_body=False)

        def do_OPTIONS(self) -> None:  # noqa: N802
            if self._serve_resource_timing_font():
                return
            if self._serve_document_charset_resource():
                return
            if self._serve_content_type_resource():
                return
            if self._serve_remote_context_resource():
                return
            if self._serve_iframe_stash_resource():
                return
            if self._serve_service_worker_request_resource():
                return
            if self._serve_common_echo_resource() or self._serve_common_slow_resource():
                return
            if self._serve_common_redirect_resource():
                return
            if self._serve_preload_count_resource():
                return
            if self._serve_empty_location_resource(emit_body=self.command != "HEAD"):
                return
            if self._serve_xhr_resource(emit_body=True):
                return
            parsed = urlparse(self.path)
            path = unquote(parsed.path)
            if path == NAVIGATION_SECOND_VISIT_PATH:
                self._serve_navigation_second_visit()
                return
            if path in SERVICE_WORKER_SCRIPT_RESOURCE_PATHS:
                self._serve_service_worker_script_resource()
                return
            if path in FETCH_ABORT_RESOURCE_PATHS | FETCH_PREFLIGHT_RESOURCE_PATHS | FETCH_RANGE_RESOURCE_PATHS | {
                "/fetch/api/resources/status.py", "/fetch/api/resources/trickle.py",
                FETCH_INSPECT_HEADERS_PATH, *FETCH_REDIRECT_RESOURCE_PATHS
            }:
                self._serve_fetch_resource_method()
                return
            if path == "/xhr/resources/delay.py":
                self._serve_xhr_delay(parsed.query, emit_body=True)
                return
            if path == "/reporting/resources/report.py":
                self._send_bytes(
                    "text/plain; charset=utf-8",
                    b"CORS allowed",
                    emit_body=True,
                    extra_headers=[
                        ("Access-Control-Allow-Origin", "*"),
                        ("Access-Control-Allow-Methods", "post"),
                        ("Access-Control-Allow-Headers", "Content-Type"),
                    ],
                )
                return
            self.send_error(404)

        def do_POST(self) -> None:  # noqa: N802
            if self._serve_resource_timing_font():
                return
            if self._serve_document_charset_resource():
                return
            if self._serve_content_type_resource():
                return
            if self._serve_remote_context_resource():
                return
            if self._serve_iframe_stash_resource():
                return
            if self._serve_service_worker_request_resource():
                return
            if self._serve_common_echo_resource() or self._serve_common_slow_resource():
                return
            if self._serve_common_redirect_resource():
                return
            if self._serve_preload_count_resource():
                return
            if self._serve_empty_location_resource(emit_body=self.command != "HEAD"):
                return
            if self._serve_xhr_resource(emit_body=True):
                return
            parsed = urlparse(self.path)
            path = unquote(parsed.path)
            if path == NAVIGATION_SECOND_VISIT_PATH:
                self._serve_navigation_second_visit()
                return
            if path in SERVICE_WORKER_SCRIPT_RESOURCE_PATHS:
                self._serve_service_worker_script_resource()
                return
            if path in FETCH_ABORT_RESOURCE_PATHS | FETCH_PREFLIGHT_RESOURCE_PATHS | FETCH_RANGE_RESOURCE_PATHS | {
                "/fetch/api/resources/status.py", "/fetch/api/resources/trickle.py",
                FETCH_INSPECT_HEADERS_PATH, *FETCH_REDIRECT_RESOURCE_PATHS
            }:
                self._serve_fetch_resource_method()
                return
            if path == FORM_SUBMISSION_PATH:
                raw = self._read_content_length_request_body()
                if raw is not None:
                    self._send_bytes(
                        "text/plain",
                        _form_submission_response(
                            parsed.query, self.headers.get("Content-Type"), raw
                        ),
                        emit_body=True,
                    )
                return
            if path == FORM_ECHO_PATH:
                raw = self._read_content_length_request_body()
                if raw is not None:
                    self._send_bytes(
                        "text/plain",
                        _form_echo_response(raw),
                        emit_body=True,
                    )
                return
            if path == ESCAPED_FORM_BODY_ECHO_PATH:
                raw = self._read_content_length_request_body()
                if raw is not None:
                    self._send_bytes(
                        "text/plain; charset=UTF-8",
                        _escaped_form_body_echo_response(raw),
                        emit_body=True,
                        extra_headers=[
                            ("X-Request-Method", self.command),
                            ("X-Request-Content-Length", self.headers.get("Content-Length", "NO")),
                            ("X-Request-Content-Type", self.headers.get("Content-Type", "NO")),
                        ],
                    )
                return
            if path == "/xhr/resources/delay.py":
                if self._consume_request_body():
                    self._serve_xhr_delay(parsed.query, emit_body=True)
                return
            if path == "/reporting/resources/report.py":
                self._serve_csp_report(parsed.query)
                return
            if path != "/__bench__/result":
                self.send_error(404)
                return
            length_str = self.headers.get("Content-Length") or "0"
            try:
                length = int(length_str)
            except ValueError:
                self.send_error(400)
                return
            if length <= 0 or length > 16 * 1024 * 1024:
                self.send_error(413)
                return
            try:
                raw = self.rfile.read(length)
            except (BrokenPipeError, ConnectionResetError):
                return
            try:
                payload = json.loads(raw.decode("utf-8", errors="replace"))
            except (ValueError, UnicodeDecodeError):
                self.send_error(400)
                return
            case_path = payload.get("case_path") if isinstance(payload, dict) else None
            if not isinstance(case_path, str) or not case_path:
                self.send_error(400)
                return
            case_path = case_path.split("#", 1)[0]
            results_store.put(case_path, payload)
            self.send_response(204)
            self.send_header("Content-Length", "0")
            self.end_headers()

        def _serve_fetch_resource_method(self) -> None:
            if self._serve_resource_timing_font():
                return
            if self._serve_document_charset_resource():
                return
            if self._serve_content_type_resource():
                return
            if self._serve_remote_context_resource():
                return
            if self._serve_iframe_stash_resource():
                return
            if self._serve_service_worker_request_resource():
                return
            if self._serve_common_echo_resource() or self._serve_common_slow_resource():
                return
            if self._serve_common_redirect_resource():
                return
            if self._serve_preload_count_resource():
                return
            if self._serve_empty_location_resource(emit_body=self.command != "HEAD"):
                return
            parsed = urlparse(self.path)
            path = unquote(parsed.path)
            if path == NAVIGATION_SECOND_VISIT_PATH:
                self._serve_navigation_second_visit()
                return
            if path in FETCH_RANGE_RESOURCE_PATHS:
                self._serve_fetch_range_resource(path, parsed.query, emit_body=self.command != "HEAD")
                return
            if self._serve_xhr_resource(emit_body=True):
                return
            if unquote(parsed.path) in SERVICE_WORKER_SCRIPT_RESOURCE_PATHS:
                self._serve_service_worker_script_resource()
                return
            if unquote(parsed.path) in FETCH_REDIRECT_RESOURCE_PATHS:
                self._serve_fetch_redirect_resource(parsed.query, emit_body=self.command != "HEAD")
                return
            if unquote(parsed.path) == FETCH_INSPECT_HEADERS_PATH:
                self._serve_fetch_inspect_headers(parsed.query, emit_body=self.command != "HEAD")
                return
            if unquote(parsed.path) in FETCH_PREFLIGHT_RESOURCE_PATHS:
                self._serve_fetch_preflight_resource(
                    unquote(parsed.path), parsed.query, emit_body=self.command != "HEAD"
                )
                return
            if unquote(parsed.path) in FETCH_ABORT_RESOURCE_PATHS:
                self._serve_fetch_abort_resource(
                    unquote(parsed.path), parsed.query, emit_body=True
                )
                return
            if unquote(parsed.path) == "/fetch/api/resources/trickle.py":
                self._serve_fetch_trickle(parsed.query, emit_body=True)
                return
            if unquote(parsed.path) != "/fetch/api/resources/status.py":
                self.send_error(501, f"Unsupported method ({self.command!r})")
                return
            if self._consume_request_body():
                self._serve_fetch_status(parsed.query, emit_body=True)

        do_PUT = _serve_fetch_resource_method

        do_PATCH = _serve_fetch_resource_method

        do_DELETE = _serve_fetch_resource_method

        def do_YO(self) -> None:  # noqa: N802 (WPT custom method)
            if self._serve_resource_timing_font():
                return
            if self._serve_document_charset_resource():
                return
            if self._serve_content_type_resource():
                return
            if self._serve_remote_context_resource():
                return
            if self._serve_iframe_stash_resource():
                return
            if self._serve_service_worker_request_resource():
                return
            if self._serve_common_echo_resource() or self._serve_common_slow_resource():
                return
            if self._serve_common_redirect_resource():
                return
            if self._serve_preload_count_resource():
                return
            if self._serve_empty_location_resource(emit_body=self.command != "HEAD"):
                return
            if self._serve_xhr_resource(emit_body=True):
                return
            parsed = urlparse(self.path)
            if unquote(parsed.path) == NAVIGATION_SECOND_VISIT_PATH:
                self._serve_navigation_second_visit()
                return
            if unquote(parsed.path) in SERVICE_WORKER_SCRIPT_RESOURCE_PATHS:
                self._serve_service_worker_script_resource()
                return
            if unquote(parsed.path) in FETCH_ABORT_RESOURCE_PATHS | FETCH_RANGE_RESOURCE_PATHS | FETCH_PREFLIGHT_RESOURCE_PATHS | {
                "/fetch/api/resources/status.py", "/fetch/api/resources/trickle.py",
                FETCH_INSPECT_HEADERS_PATH, *FETCH_REDIRECT_RESOURCE_PATHS
            }:
                self._serve_fetch_resource_method()
                return
            if unquote(parsed.path) != "/xhr/resources/delay.py":
                self.send_error(404)
                return
            if self._consume_request_body():
                self._serve_xhr_delay(parsed.query, emit_body=True)

        def log_message(self, format: str, *args: object) -> None:  # noqa: A003 (stdlib name)
            return

        def _serve_websocket(self) -> None:
            parsed = urlparse(self.path)
            path = unquote(parsed.path)
            if path not in {"/set-cookie-secure", "/echo-cookie", "/echo"}:
                self.send_error(404)
                return
            key = self.headers.get("Sec-WebSocket-Key")
            if not key:
                self.send_error(400)
                return
            self.protocol_version = "HTTP/1.1"
            self.send_response(101)
            self.send_header("Upgrade", "websocket")
            self.send_header("Connection", "Upgrade")
            self.send_header("Sec-WebSocket-Accept", _websocket_accept_key(key.strip()))
            if path == "/set-cookie-secure":
                set_cookie = _wpt_cookie_websocket_set_cookie(parsed.query)
                if set_cookie is not None:
                    self.send_header("Set-Cookie", set_cookie)
            self.end_headers()
            if path == "/echo-cookie":
                cookie = self.headers.get("Cookie", "")
                try:
                    self.wfile.write(_websocket_text_frame(cookie))
                    self.wfile.flush()
                except (BrokenPipeError, ConnectionResetError, OSError):
                    return
            if path == "/echo":
                self._serve_websocket_echo()
            else:
                self._wait_for_websocket_close()

        def _read_exact_websocket_bytes(self, length: int) -> bytes | None:
            chunks = bytearray()
            try:
                while len(chunks) < length:
                    chunk = self.rfile.read(length - len(chunks))
                    if not chunk:
                        return None
                    chunks.extend(chunk)
            except (TimeoutError, BrokenPipeError, ConnectionResetError, OSError):
                return None
            return bytes(chunks)

        def _read_websocket_frame(self) -> tuple[bool, int, bytes] | None:
            header = self._read_exact_websocket_bytes(2)
            if header is None:
                return None
            final = bool(header[0] & 0x80)
            opcode = header[0] & 0x0F
            masked = bool(header[1] & 0x80)
            length = header[1] & 0x7F
            if length == 126:
                encoded_length = self._read_exact_websocket_bytes(2)
                if encoded_length is None:
                    return None
                length = int.from_bytes(encoded_length, "big")
            elif length == 127:
                encoded_length = self._read_exact_websocket_bytes(8)
                if encoded_length is None:
                    return None
                length = int.from_bytes(encoded_length, "big")
            if not masked or length > _MAX_WEBSOCKET_FRAME_BYTES:
                return None
            mask = self._read_exact_websocket_bytes(4)
            payload = self._read_exact_websocket_bytes(length)
            if mask is None or payload is None:
                return None
            unmasked = bytes(
                value ^ mask[index % len(mask)]
                for index, value in enumerate(payload)
            )
            return final, opcode, unmasked

        def _serve_websocket_echo(self) -> None:
            self.close_connection = True
            try:
                self.connection.settimeout(2.0)
                while True:
                    frame = self._read_websocket_frame()
                    if frame is None:
                        return
                    final, opcode, payload = frame
                    if opcode == 0x8:
                        self.wfile.write(_websocket_frame(payload, opcode=0x8))
                        self.wfile.flush()
                        return
                    if opcode == 0x9:
                        self.wfile.write(_websocket_frame(payload, opcode=0xA))
                    elif opcode in {0x0, 0x1, 0x2}:
                        self.wfile.write(
                            _websocket_frame(payload, opcode=opcode, final=final)
                        )
                    elif opcode != 0xA:
                        self.wfile.write(
                            _websocket_frame(b"\x03\xea", opcode=0x8)
                        )
                        self.wfile.flush()
                        return
                    self.wfile.flush()
            except (TimeoutError, BrokenPipeError, ConnectionResetError, OSError):
                return

        def _wait_for_websocket_close(self) -> None:
            self.close_connection = True
            try:
                self.connection.settimeout(2.0)
                self.rfile.read(2)
            except (TimeoutError, BrokenPipeError, ConnectionResetError, OSError):
                return

        def _response_template_context(self, path: str) -> dict[str, object]:
            port = int(getattr(self.server, "wpt_primary_port", self.server.server_address[1]))
            alternate_port = int(getattr(self.server, "wpt_alternate_port", port))
            https_port = int(getattr(self.server, "wpt_https_port", port))
            alternate_https_port = int(getattr(self.server, "wpt_alternate_https_port", https_port))
            hostname = _host_header_hostname(self.headers.get("Host"))
            primary_hostname = str(getattr(self.server, "wpt_primary_hostname", hostname))
            normalized_hostname = hostname.lower()
            if (
                normalized_hostname == WPT_MIXED_CONTENT_HOSTNAME
                or normalized_hostname.endswith("." + WPT_MIXED_CONTENT_HOSTNAME)
            ):
                primary_hostname = WPT_MIXED_CONTENT_HOSTNAME
            return {
                "port": port, "alternate_port": alternate_port,
                "remote_port": int(getattr(self.server, "wpt_remote_port", alternate_port)),
                "https_port": https_port, "alternate_https_port": alternate_https_port,
                "remote_https_port": int(getattr(self.server, "wpt_remote_https_port", alternate_https_port)),
                "request_port": int(self.server.server_address[1]),
                "request_scheme": str(getattr(self.server, "wpt_request_scheme", "http")),
                "request_path": path, "request_hostname": hostname,
                "primary_hostname": primary_hostname,
                "request_headers": self.headers,
            }

        def _substitute_response_template(
            self, body: bytes, path: str, query: str, *, escape_type: str,
        ) -> bytes:
            return _substitute_wpt_template_variables(
                body, query=query, escape_type=escape_type,
                **self._response_template_context(path),
            )

        def _serve_preload_count_resource(self) -> bool:
            parsed = urlsplit(self.path)
            if unquote(parsed.path) != PRELOAD_COUNT_PATH:
                return False
            # The upstream handler only reads GET parameters, for every method.
            self.close_connection = True
            stash_path = PRELOAD_COUNT_PATH.rsplit("/", 1)[0] + "/"
            params = parse_qs(parsed.query, keep_blank_values=True, encoding="latin-1")
            try:
                action = params["action"][0]
            except KeyError:
                # Upstream takes the counter before reading the required action.
                fetch_stash.take(PRELOAD_COUNT_KEY, path=stash_path)
                self.send_error(500)
                return True
            if action == "result":
                count = fetch_stash.take(PRELOAD_COUNT_KEY, path=stash_path) or 0
                status, content_type = 200, "text/javascript"
                body = f"preloadCount = {count};".encode("ascii")
            else:
                fetch_stash.increment(PRELOAD_COUNT_KEY, path=stash_path)
                status, content_type, body = 404, None, b"No entry is found"
            self._send_bytes(
                content_type, body, emit_body=self.command != "HEAD",
                status_code=status, cache_control=None,
                extra_headers=[("Connection", "close")],
            )
            return True

        def _serve_service_worker_request_resource(self) -> bool:
            parsed = urlsplit(self.path)
            path = unquote(parsed.path)
            if path not in SERVICE_WORKER_REQUEST_RESOURCE_PATHS:
                return False
            # wptserve's RequestHeaders lowercases names, preserves ByteString
            # values, and joins repeated fields after trimming each value.
            fields: dict[str, list[str]] = {}
            for name, value in self.headers.items():
                fields.setdefault(name.lower(), []).append(value)
            request_headers = {
                name: values[0] if len(values) == 1 else ", ".join(value.strip() for value in values)
                for name, values in fields.items()
            }
            # The Python responses close the connection even if the handler
            # did not consume the request body.
            self.close_connection = True
            if path == SERVICE_WORKER_ACCESS_CONTROL_PATH:
                self._serve_service_worker_access_control(parsed.query, request_headers)
            else:
                self._send_python_handler_response(
                    path, parsed.query, json.dumps(request_headers).encode("utf-8"),
                    headers=[("Content-Type", "application/json")],
                )
            return True

        def _serve_service_worker_access_control(
            self, query: str, request_headers: dict[str, str]
        ) -> None:
            params = parse_qs(query, keep_blank_values=True, encoding="latin-1")
            headers = [
                ("X-ServiceWorker-ServerHeader", "SetInTheServer"),
                *_service_worker_cors_headers(params),
            ]
            status = 200
            username, password = "", ""
            try:
                if any(not _valid_static_response_header(name, value) for name, value in headers):
                    raise ValueError("Invalid CORS response header")
                if "authorization" in request_headers:
                    scheme, data = request_headers["authorization"].split(" ", 1)
                    if scheme != "Basic":
                        self.send_error(400)
                        return
                    username, password = base64.b64decode(data).decode("latin-1").split(":", 1)
                if ("Auth" in params and not username) or "AuthFail" in params:
                    status = 401
                    headers.append(("WWW-Authenticate", 'Basic realm="Restricted"'))
                    body = b"Authentication canceled"
                elif "PNGIMAGE" in params:
                    headers.append(("Content-Type", "image/png"))
                    body = base64.b64decode(
                        "iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAYAAAAf8/9hAAAAAXNSR0IArs4c6QAAAARnQU1B"
                        "AACxjwv8YQUAAAAJcEhZcwAADsQAAA7EAZUrDhsAAAAhSURBVDhPY3wro/KfgQLABKXJBqMG"
                        "jBoAAqMGDLwBDAwAEsoCTFWunmQAAAAASUVORK5CYII="
                    )
                elif "VIDEO" in params:
                    extension = "mp4" if "mp4" in params else "webm"
                    headers.append(("Content-Type", f"video/{extension}"))
                    body = (wpt_root / "media" / f"movie_5.{extension}").read_bytes()
                    if "PartialContent" in params:
                        length = len(body)
                        if length == 0:
                            raise ValueError("File is too small for range requests")
                        start, end = 0, length - 1
                        if "range" in request_headers:
                            match = re.fullmatch(r"bytes=([0-9]*)-([0-9]*)", request_headers["range"])
                            if match is None:
                                raise ValueError("Invalid range")
                            first, last = match.groups()
                            start = int(first) if first else 0
                            if last:
                                end = int(last)
                            elif start == 0 and first == "0":
                                end = 0
                        status = 206
                        headers.append(("Content-Range", f"bytes {start}-{end}/{length}"))
                        body = body[start:end + 1]
                else:
                    raw_body = self._read_content_length_request_body(ignore_transfer_encoding=True)
                    if raw_body is None:
                        return
                    fields, files = _service_worker_form_data(
                        self.command, request_headers.get("content-type"), raw_body,
                    )
                    cookie = SimpleCookie(request_headers.get("cookie", "")).get("cookie")
                    data = {
                        "jsonpResult": "success",
                        "method": self.command,
                        "headers": request_headers,
                        "body": raw_body.decode("latin-1"),
                        "files": files,
                        "GET": {name: values[0] for name, values in params.items()},
                        "POST": fields,
                        "username": username or "undefined",
                        "password": password if username else "undefined",
                        "cookie": cookie.value if cookie is not None else "undefined",
                    }
                    body = f"report( {json.dumps(data)} )".encode("utf-8")
            except (CookieError, OSError, ValueError):
                self.send_error(500)
                return
            self._send_python_handler_response(
                SERVICE_WORKER_ACCESS_CONTROL_PATH, query, body, headers=headers, status_code=status,
            )

        def _serve_common_echo_resource(self) -> bool:
            parsed = urlsplit(self.path)
            if unquote(parsed.path) != COMMON_ECHO_PATH:
                return False
            # The handler only reads GET parameters, even for POST. Close the
            # connection instead of waiting for an unused request body.
            self.close_connection = True
            try:
                params = parse_qs(parsed.query, keep_blank_values=True, encoding="latin-1")
                # wptserve's Request.GET preserves percent-decoded bytes and
                # MultiDict.first selects the first value, including an empty one.
                body = params["content"][0].encode("latin-1")
            except KeyError:
                self.send_error(500)
                return True
            self._send_python_handler_response(
                COMMON_ECHO_PATH, parsed.query, body,
                headers=[("Content-Type", "text/html"), ("X-XSS-Protection", "0")],
            )
            return True

        def _serve_common_slow_resource(self) -> bool:
            parsed = urlsplit(self.path)
            if unquote(parsed.path) != COMMON_SLOW_PATH:
                return False
            self.close_connection = True
            delay = _wpt_delay_seconds(parsed.query, parameter="delay", default_ms=2000.0)
            if delay is None:
                self.send_error(500)
                return True
            try:
                time.sleep(delay)
            except (OverflowError, OSError):
                self.send_error(500)
                return True
            self._send_python_handler_response(COMMON_SLOW_PATH, parsed.query, b"")
            return True

        def _serve(self, *, emit_body: bool) -> None:
            if self._serve_resource_timing_font():
                return
            if self._serve_document_charset_resource():
                return
            if self._serve_content_type_resource():
                return
            try:
                self._serve_response(emit_body=emit_body)
            except WptPipeError:
                self.send_error(500, "Invalid WPT template or pipe")

        def _serve_clear_site_data_echo(self, query: str) -> None:
            # wptserve uses the unique query names, including bare names such as ?storage.
            directives = parse_qs(query, keep_blank_values=True, encoding="latin-1")
            value = ",".join(f'"{name}"' for name in directives)
            if not _valid_static_response_header("Clear-Site-Data", value):
                self.send_error(400)
                return
            self._send_python_handler_response(
                CLEAR_SITE_DATA_ECHO_PATH, query, CLEAR_SITE_DATA_ECHO_BODY,
                headers=[("Content-Type", "text/html"), ("Clear-Site-Data", value)],
            )

        def _serve_clear_site_data_cookie(self, query: str) -> None:
            params = parse_qs(query, keep_blank_values=True, encoding="latin-1")
            if "location" not in params:
                self.send_error(500)
                return
            target = params.get("target", ["*"])[0]
            value = f'"{target}"'
            if not _valid_static_response_header("Clear-Site-Data", value):
                self.send_error(400)
                return
            clear = ("Clear-Site-Data", value)
            cookie = ("Set-Cookie", "testSetWithClear=true")
            ordered = (clear, cookie) if params["location"][0] == "after" else (cookie, clear)
            self._send_python_handler_response(
                CLEAR_SITE_DATA_COOKIE_PATH, query,
                b'<script>window.opener.postMessage(document.cookie, "*");</script>',
                headers=[("Content-Type", "text/html"), *ordered],
            )

        def _serve_response(self, *, emit_body: bool) -> None:
            if self._serve_remote_context_resource():
                return
            if self._serve_iframe_stash_resource():
                return
            if self._serve_service_worker_request_resource():
                return
            if self._serve_common_echo_resource() or self._serve_common_slow_resource():
                return
            if self._serve_common_redirect_resource():
                return
            if self._serve_preload_count_resource():
                return
            if self._serve_empty_location_resource(emit_body=emit_body):
                return
            if self._serve_xhr_resource(emit_body=emit_body):
                return
            parsed = urlparse(self.path)
            path = unquote(parsed.path)
            if path == (
                "/html/semantics/embedded-content/media-elements/loading-the-media-resource/"
                "resources/delayed-broken-video.py"
            ):
                time.sleep(0.1)
                self._send_bytes("text/plain", b"FAIL", emit_body=emit_body)
                return
            if path == CLEAR_SITE_DATA_CONTROLLED_PATH:
                self._send_python_handler_response(
                    path, parsed.query, b"FROM_NETWORK",
                    headers=[("Content-Type", "text/html")],
                )
                return
            if path == CLEAR_SITE_DATA_ECHO_PATH:
                self._serve_clear_site_data_echo(parsed.query)
                return
            if path == CLEAR_SITE_DATA_COOKIE_PATH:
                self._serve_clear_site_data_cookie(parsed.query)
                return
            if path == EVENTSOURCE_MESSAGE_PATH:
                params = parse_qs(parsed.query, keep_blank_values=True, encoding="latin-1")
                mime = params.get("mime", ["text/event-stream"])[0]
                message = params.get("message", ["data: data"])[0].encode("latin-1")
                newline = b"" if params.get("newline", [None])[0] == "none" else b"\n\n"
                try:
                    delay = int(params.get("sleep", ["0"])[0]) / 1000
                    if delay < 0:
                        raise ValueError("negative sleep")
                except ValueError:
                    self.send_error(500)
                    return
                if delay and stopping.wait(delay):
                    return
                self._send_bytes(mime, message + newline + b"\n", emit_body=emit_body, cache_control=None)
                return
            if path == NAVIGATION_SECOND_VISIT_PATH:
                self._serve_navigation_second_visit()
                return
            if path in FETCH_RANGE_RESOURCE_PATHS:
                self._serve_fetch_range_resource(path, parsed.query, emit_body=emit_body)
                return
            if path in SERVICE_WORKER_SCRIPT_RESOURCE_PATHS:
                self._serve_service_worker_script_resource()
                return
            if path == LINK_STYLESHEET_COUNTER_PATH:
                self._serve_link_stylesheet_counter(parsed.query, emit_body=emit_body)
                return
            if path in FETCH_REDIRECT_RESOURCE_PATHS:
                self._serve_fetch_redirect_resource(parsed.query, emit_body=emit_body)
                return
            if path in FETCH_PREFLIGHT_RESOURCE_PATHS:
                self._serve_fetch_preflight_resource(path, parsed.query, emit_body=emit_body)
                return
            if path == (
                "/html/semantics/scripting-1/the-script-element/"
                "serve-with-content-type.py"
            ):
                self._serve_script_with_content_type(parsed.query, emit_body=emit_body)
                return
            if path == "/fetch/api/resources/status.py":
                self._serve_fetch_status(parsed.query, emit_body=emit_body)
                return
            if path == "/fetch/api/resources/trickle.py":
                self._serve_fetch_trickle(parsed.query, emit_body=emit_body)
                return
            if path in FETCH_ABORT_RESOURCE_PATHS:
                self._serve_fetch_abort_resource(path, parsed.query, emit_body=emit_body)
                return
            # wptserve writes .asis files directly before pipelines run.
            pipe_status_code = None if path.endswith(".asis") else _pipe_response_status(parsed.query)
            if path == "/reporting/resources/report.py":
                self._serve_csp_report(parsed.query, emit_body=emit_body)
                return
            if path == "/resources/testharnessreport.js":
                self._send_bytes(
                    "application/javascript; charset=utf-8",
                    _bench_report_bridge(
                        _bridge_timeout_multiplier_from_query(parsed.query)
                    ),
                    emit_body=emit_body,
                )
                return
            if path == "/resources/testdriver-vendor.js":
                self._send_bytes("application/javascript; charset=utf-8", BENCH_TESTDRIVER_VENDOR_BRIDGE, emit_body=emit_body)
                return
            if path == FORM_ECHO_PATH:
                self._send_bytes("text/plain", b"", emit_body=emit_body)
                return
            if path == FORM_SUBMISSION_PATH:
                self._send_bytes(
                    "text/plain",
                    _form_submission_response(
                        parsed.query, self.headers.get("Content-Type"), b""
                    ),
                    emit_body=emit_body,
                )
                return
            if path == "/xhr/resources/delay.py":
                self._serve_xhr_delay(parsed.query, emit_body=emit_body)
                return
            if path == "/web-animations/resources/xhr-doc.py":
                self._send_bytes(
                    "text/html;charset=utf-8",
                    b"<!doctype html><div id=test></div>",
                    emit_body=emit_body,
                )
                return
            if path == "/workers/semantics/encodings/003-1.py":
                self._send_bytes(
                    "text/plain; charset=utf-8",
                    _workers_url_encoding_response(parsed.query),
                    emit_body=emit_body,
                )
                return
            if path == "/fetch/api/resources/status.py":
                self._serve_fetch_status(parsed.query, emit_body=emit_body)
                return
            if path == "/fetch/api/resources/trickle.py":
                self._serve_fetch_trickle(parsed.query, emit_body=emit_body)
                return
            if path in FETCH_ABORT_RESOURCE_PATHS:
                self._serve_fetch_abort_resource(path, parsed.query, emit_body=emit_body)
                return
            if path == CLEAR_SITE_DATA_COOKIE_PATH:
                self._serve_clear_site_data_cookie(parsed.query)
                return
            if path == CLEAR_SITE_DATA_CACHE_PATH:
                self._serve_clear_site_data_cache(parsed.query)
                return
            if path == FETCH_INSPECT_HEADERS_PATH:
                self._serve_fetch_inspect_headers(parsed.query, emit_body=emit_body)
                return
            if path == "/fetch/nosniff/resources/js.py":
                self._serve_nosniff_javascript(parsed.query, emit_body=emit_body)
                return
            if path == (
                "/html/semantics/scripting-1/the-script-element/module/"
                "resources/delayed-modulescript.py"
            ):
                self._serve_delayed_module_script(parsed.query, emit_body=emit_body)
                return
            if path == (
                "/html/semantics/scripting-1/the-script-element/"
                "resources/load-error-events.py"
            ):
                self._serve_script_load_error_events(parsed.query, emit_body=emit_body)
                return
            if path == JSON_LOAD_ERROR_PATH:
                self._serve_script_load_error_events(
                    parsed.query, emit_body=emit_body, json_module=True,
                )
                return
            if path == JSON_THEN_JS_PATH:
                self._serve_json_then_js(parsed.query, emit_body=emit_body)
                return
            if path in {"/wasm/webapi/status.py", "/wasm/webapi/webapi/status.py"}:
                status_code = _wasm_webapi_status_code(parsed.query)
                if status_code is None:
                    self.send_error(400)
                    return
                self._send_bytes(
                    "application/wasm",
                    _EMPTY_WASM_MODULE,
                    emit_body=emit_body,
                    status_code=status_code,
                )
                return

            if path == (
                "/html/semantics/scripting-1/the-script-element/module/"
                "dynamic-import/beta/redirect.py"
            ):
                params = parse_qs(parsed.query, keep_blank_values=True)
                try:
                    status_code = int(params.get("status", ["302"])[0])
                except ValueError:
                    status_code = 302
                location = params.get("location", [""])[0]
                if not 100 <= status_code <= 599 or any(
                    character in location for character in "\r\n"
                ):
                    self.send_error(400)
                    return
                self._send_bytes(
                    "text/plain; charset=utf-8",
                    b"",
                    emit_body=emit_body,
                    extra_headers=[("Location", location)],
                    status_code=status_code,
                )
                return
            if path == "/common/redirect-opt-in.py":
                redirect = _redirect_fixture_response(parsed.query)
                if redirect is None:
                    self.send_error(400)
                    return
                status_code, location = redirect
                redirect_headers = [
                    ("Cache-Control", "no-cache"),
                    ("Pragma", "no-cache"),
                    ("Location", location),
                    ("Timing-Allow-Origin", "*"),
                ]
                self._send_bytes(
                    "text/plain; charset=utf-8",
                    b"",
                    emit_body=emit_body,
                    extra_headers=redirect_headers,
                    status_code=status_code,
                )
                return
            if path == "/content-security-policy/support/resource.py":
                body, headers = _content_security_policy_resource_response()
                self._send_bytes(
                    "application/json; charset=utf-8",
                    body,
                    emit_body=emit_body,
                    extra_headers=headers,
                )
                return
            if path == "/workers/modules/resources/export-on-load-script.py":
                body, headers = _workers_modules_export_on_load_script_response()
                self._send_bytes(
                    "text/javascript",
                    body,
                    emit_body=emit_body,
                    extra_headers=headers,
                )
                return
            cleaned = _legacy_wpt_resource_alias(path) or path.lstrip("/")
            if ".." in cleaned.split("/"):
                self.send_error(404)
                return
            is_any_js_window_wrapper = (
                cleaned.endswith(".any.html")
                and _is_any_js_window_wrapper_request(parsed.query)
            )
            is_window_js_window_wrapper = (
                cleaned.endswith(".window.html")
                and _is_window_js_window_wrapper_request(parsed.query)
            )
            generated_source = generated_wrapper_source(cleaned)
            generated_wrapper = (
                generated_source is not None and not (wpt_root / cleaned).is_file()
            )
            if is_any_js_window_wrapper:
                source_cleaned = cleaned.removesuffix(".any.html") + ".any.js"
            elif is_window_js_window_wrapper:
                source_cleaned = cleaned.removesuffix(".window.html") + ".window.js"
            elif generated_wrapper:
                source_cleaned = generated_source
            elif is_any_js_worker_script_path(cleaned):
                source_cleaned = any_js_source_script_path(cleaned)
            else:
                source_cleaned = cleaned
            file_path = (wpt_root / source_cleaned).resolve()
            try:
                file_path.relative_to(wpt_root.resolve())
            except ValueError:
                self.send_error(404)
                return
            if not file_path.exists():
                self.send_error(404)
                return
            if file_path.is_dir():
                # wptserve lists directories, including the WPT root. Tests may
                # fetch "/" without depending on a checkout-specific index file.
                if not parsed.path.endswith("/"):
                    self._send_bytes(
                        None,
                        b"",
                        emit_body=emit_body,
                        status_code=301,
                        extra_headers=[("Location", parsed._replace(path=parsed.path + "/").geturl())],
                    )
                    return
                try:
                    body = _directory_listing_body(file_path, path)
                except OSError:
                    self.send_error(500)
                    return
                self._send_bytes("text/html; charset=utf-8", body, emit_body=emit_body)
                return
            try:
                body = file_path.read_bytes()
            except OSError:
                self.send_error(500)
                return
            if file_path.suffix == ".asis":
                # Preserve the entire wire response, including missing header
                # terminators, duplicate framing fields and malformed bytes.
                # Like wptserve's AsIsHandler, bypass generated headers, HEAD
                # body suppression, sidecars, substitution and response pipes.
                self.close_connection = True
                try:
                    self.wfile.write(body)
                except (BrokenPipeError, ConnectionResetError):
                    pass
                return
            if is_any_js_window_wrapper:
                self._send_bytes(
                    "text/html; charset=utf-8",
                    _any_js_window_wrapper(path, body),
                    emit_body=emit_body,
                    status_code=pipe_status_code or 200,
                )
                return
            if is_window_js_window_wrapper:
                self._send_bytes(
                    "text/html; charset=utf-8",
                    _window_js_window_wrapper(path, body),
                    emit_body=emit_body,
                    status_code=pipe_status_code or 200,
                )
                return
            if _needs_wpt_template_substitution(file_path.name, body, parsed.query):
                body = self._substitute_response_template(
                    body, path, parsed.query,
                    escape_type=_template_escape_type(file_path.name, parsed.query),
                )
            static_header_context = self._response_template_context(path)

            def static_headers() -> list[tuple[str, str]]:
                return _static_response_headers(
                    file_path,
                    parsed.query,
                    **static_header_context,
                )

            if generated_wrapper:
                if cleaned.endswith(".worker.html"):
                    meta = parse_any_js_meta(body.decode("utf-8", errors="replace"))
                    wrapper = _wpt_worker_wrapper_html(
                        any_js_worker_script_path(source_cleaned),
                        query=parsed.query,
                        long_timeout=meta.timeout_multiplier > 1.0,
                    ).encode("utf-8")
                else:
                    wrapper = _js_window_wrapper(
                        cleaned, body, any_js_global=cleaned.endswith(".any.html"),
                    )
                self._send_bytes(
                    "text/html; charset=utf-8",
                    _inject_bench_report_bridge_config(
                        wrapper, self._harness_timeout_multiplier(path, parsed.query)
                    ),
                    emit_body=emit_body,
                    extra_headers=static_headers(),
                    status_code=pipe_status_code or 200,
                )
                return

            script_wrapper_global = script_js_wrapper_global(parsed.query)
            if script_wrapper_global is not None:
                body_text = body.decode("utf-8", errors="replace")
                if script_wrapper_global == SCRIPT_JS_WINDOW_GLOBAL and cleaned.endswith(
                    ".window.js"
                ):
                    wrapper = _wpt_window_js_wrapper_html(
                        cleaned,
                        body_text,
                        query=parsed.query,
                    ).encode("utf-8")
                elif (
                    script_wrapper_global == SCRIPT_JS_DEDICATED_WORKER_GLOBAL
                    and cleaned.endswith(".worker.js")
                ):
                    wrapper = _wpt_dedicated_worker_js_wrapper_html(
                        cleaned,
                        query=parsed.query,
                    ).encode("utf-8")
                else:
                    self.send_error(404)
                    return
                wrapper = _inject_bench_report_bridge_config(
                    wrapper,
                    self._harness_timeout_multiplier(path, parsed.query),
                )
                self._send_bytes(
                    "text/html; charset=utf-8",
                    wrapper,
                    emit_body=emit_body,
                    extra_headers=static_headers(),
                    status_code=pipe_status_code or 200,
                )
                return
            wrapper_global = any_js_wrapper_global(parsed.query)
            if wrapper_global is not None:
                if not cleaned.endswith(".any.js"):
                    self.send_error(404)
                    return
                body_text = body.decode("utf-8", errors="replace")
                if wrapper_global == ANY_JS_WINDOW_GLOBAL:
                    wrapper = _wpt_any_window_wrapper_html(
                        cleaned,
                        body_text,
                        query=parsed.query,
                    ).encode("utf-8")
                elif wrapper_global == ANY_JS_DEDICATED_WORKER_GLOBAL:
                    wrapper = _wpt_any_dedicated_worker_wrapper_html(
                        cleaned,
                        body_text,
                        query=parsed.query,
                    ).encode("utf-8")
                else:
                    self.send_error(404)
                    return
                wrapper = _inject_bench_report_bridge_config(
                    wrapper,
                    self._harness_timeout_multiplier(path, parsed.query),
                )
                self._send_bytes(
                    "text/html; charset=utf-8",
                    wrapper,
                    emit_body=emit_body,
                    extra_headers=static_headers(),
                    status_code=pipe_status_code or 200,
                )
                return
            if is_any_js_worker_script_path(cleaned):
                body_text = body.decode("utf-8", errors="replace")
                wrapper = _wpt_any_dedicated_worker_wrapper_js(
                    source_cleaned,
                    body_text,
                ).encode("utf-8")
                self._send_bytes(
                    "application/javascript; charset=utf-8",
                    wrapper,
                    emit_body=emit_body,
                    extra_headers=static_headers(),
                    status_code=pipe_status_code or 200,
                )
                return
            mime, _ = mimetypes.guess_type(str(file_path))
            if mime is None:
                mime = "application/octet-stream"
            response_headers = static_headers()
            if mime == "text/html" and not _headers_include(
                response_headers, "Content-Length"
            ):
                body = _inject_bench_report_bridge_config(
                    body,
                    self._harness_timeout_multiplier(path, parsed.query),
                )
            delay_seconds = _pipe_trickle_delay_seconds(parsed.query)
            if delay_seconds > 0:
                time.sleep(delay_seconds)
            # Use wptserve's HTTP version for ordinary files and signal the
            # fixture handler's default connection close.
            if (
                self.request_version == "HTTP/1.1"
                and self.protocol_version == "HTTP/1.0"
                and not _headers_include(response_headers, "Connection")
            ):
                self.protocol_version = "HTTP/1.1"
                response_headers.append(("Connection", "close"))
            self._send_bytes(
                mime,
                body,
                emit_body=emit_body,
                extra_headers=response_headers,
                status_code=pipe_status_code or 200,
                cache_control=None,
            )

        def _consume_request_body(self) -> bool:
            transfer_encoding = self.headers.get("Transfer-Encoding")
            length_str = self.headers.get("Content-Length")
            if transfer_encoding is not None:
                if length_str is not None:
                    return self._reject_request_body(400)
                codings = [
                    coding.strip().lower()
                    for coding in transfer_encoding.split(",")
                ]
                if (
                    not codings
                    or any(not coding for coding in codings)
                    or codings[-1] != "chunked"
                    or codings.count("chunked") != 1
                ):
                    return self._reject_request_body(400)
                return self._consume_chunked_request_body()
            if length_str is None:
                return True
            try:
                length = int(length_str)
            except ValueError:
                return self._reject_request_body(400)
            if length < 0:
                return self._reject_request_body(400)
            if length > MAX_REQUEST_BODY_BYTES:
                return self._reject_request_body(413)
            return self._discard_request_body_bytes(length)

        def _consume_chunked_request_body(self) -> bool:
            total = 0
            try:
                while True:
                    size_line = self.rfile.readline(MAX_REQUEST_BODY_LINE_BYTES + 1)
                    if (
                        not size_line
                        or len(size_line) > MAX_REQUEST_BODY_LINE_BYTES
                        or not size_line.endswith(b"\r\n")
                    ):
                        return self._reject_request_body(400)
                    size_token = size_line[:-2].split(b";", 1)[0].strip()
                    if re.fullmatch(rb"[0-9A-Fa-f]+", size_token) is None:
                        return self._reject_request_body(400)
                    chunk_size = int(size_token, 16)
                    if chunk_size == 0:
                        return self._consume_chunked_request_trailers()
                    if chunk_size > MAX_REQUEST_BODY_BYTES - total:
                        return self._reject_request_body(413)
                    if not self._discard_request_body_bytes(chunk_size):
                        return False
                    if self.rfile.read(2) != b"\r\n":
                        return self._reject_request_body(400)
                    total += chunk_size
            except (BrokenPipeError, ConnectionResetError, OSError):
                self.close_connection = True
                return False

        def _consume_chunked_request_trailers(self) -> bool:
            total = 0
            try:
                while True:
                    line = self.rfile.readline(MAX_REQUEST_BODY_LINE_BYTES + 1)
                    if (
                        not line
                        or len(line) > MAX_REQUEST_BODY_LINE_BYTES
                        or not line.endswith(b"\r\n")
                    ):
                        return self._reject_request_body(400)
                    total += len(line)
                    if total > MAX_REQUEST_BODY_LINE_BYTES:
                        return self._reject_request_body(413)
                    if line == b"\r\n":
                        return True
            except (BrokenPipeError, ConnectionResetError, OSError):
                self.close_connection = True
                return False

        def _discard_request_body_bytes(self, length: int) -> bool:
            try:
                remaining = length
                while remaining > 0:
                    chunk = self.rfile.read(min(remaining, 64 * 1024))
                    if not chunk:
                        self.close_connection = True
                        return False
                    remaining -= len(chunk)
                return True
            except (BrokenPipeError, ConnectionResetError, OSError):
                self.close_connection = True
                return False

        def _reject_request_body(self, status_code: int) -> bool:
            self.close_connection = True
            self.send_error(status_code)
            return False

        def _serve_link_stylesheet_counter(self, query: str, *, emit_body: bool) -> None:
            params = parse_qs(query, keep_blank_values=True)
            try:
                count = int(fetch_stash.take(params["id"][0], path=LINK_STYLESHEET_COUNTER_PATH))
            except (KeyError, TypeError, ValueError):
                count = 0
            if "count" in params:
                self._send_bytes(
                    "text/html", str(count).encode("ascii"),
                    emit_body=emit_body, cache_control=None,
                )
                return
            try:
                fetch_stash.put(
                    params["id"][0], str(count + 1), path=LINK_STYLESHEET_COUNTER_PATH,
                )
            except (KeyError, ValueError):
                self.send_error(500)
                return
            self._send_bytes(
                "text/css", b"body {color: red;}",
                emit_body=emit_body, cache_control=None,
            )

        def _serve_service_worker_invalid_chunked(self, *, delayed: bool) -> None:
            self.close_connection = True
            self.protocol_version = self.request_version
            try:
                self.send_response(200)
                self.send_header("Content-Type", "application/javascript")
                self.send_header("Transfer-Encoding", "chunked")
                # wptserve adds a length for the returned body, but not for
                # the explicit writer used by the delayed variant.
                if not delayed:
                    self.send_header("Content-Length", "6")
                self.end_headers()
                self.wfile.flush()
                if delayed and stopping.wait(1):
                    return
                # An explicit upstream writer also emits its bytes for HEAD.
                if delayed or self.command != "HEAD":
                    self.wfile.write(b"XX\r\n\r\n")
                    self.wfile.flush()
            except OSError:
                return

        def _serve_service_worker_script_resource(self) -> None:
            parsed = urlsplit(self.path)
            path = unquote(parsed.path)
            if path.endswith(("/invalid-chunked-encoding.py", "/invalid-chunked-encoding-with-flush.py")):
                self._serve_service_worker_invalid_chunked(delayed=path.endswith("-with-flush.py"))
                return
            if not self._consume_request_body():
                return
            params = parse_qs(parsed.query, keep_blank_values=True, encoding="latin-1")
            headers: list[tuple[str, str]] = []
            status = 200
            body = b""
            try:
                if path.endswith("/redirect.py"):
                    status = int(params.get("Status", ["302"])[0])
                    headers.append(("Location", params["Redirect"][0]))
                    headers.extend(_service_worker_cors_headers(params))
                elif path.endswith("/mime-type-worker.py"):
                    if "mime" in params:
                        headers.append(("Content-Type", params["mime"][0]))
                elif path.endswith("/import-mime-type-worker.py"):
                    headers.append(("Content-Type", "application/javascript"))
                    suffix = "?mime=" + params["mime"][0] if "mime" in params else ""
                    body = f"importScripts('./mime-type-worker.py{suffix}');".encode("latin-1")
                elif path.endswith("/malformed-worker.py"):
                    # Upstream selects on the complete, undecoded query.
                    script = SERVICE_WORKER_MALFORMED_SCRIPTS.get(parsed.query)
                    if script is None:
                        self.send_error(500)
                        return
                    headers.append(("Content-Type", "application/javascript"))
                    body = script.encode("utf-8")
                else:
                    headers = [
                        ("Cache-Control", "no-cache, must-revalidate"),
                        ("Pragma", "no-cache"),
                        ("Content-Type", "application/javascript"),
                    ]
                    if path.endswith("/update-worker-from-file.py"):
                        count = fetch_stash.increment(params["Key"][0], path=parsed.path)
                        if count > 2:
                            self.send_error(500, "Unknown update worker state")
                            return
                        filename = os.fsdecode(params["First" if count == 1 else "Second"][0].encode("latin-1"))
                        source = ((wpt_root / path.lstrip("/")).parent / filename).resolve()
                        source.relative_to(wpt_root.resolve())
                        body = source.read_bytes()
                    elif path.endswith("/ServiceWorkerGlobalScope/resources/update-worker.py"):
                        headers = [
                            ("Cache-Control", "max-age: 0"),
                            ("Content-Type", "application/javascript"),
                        ]
                        source = (wpt_root / path.lstrip("/")).with_suffix(".js")
                        script = source.read_text(encoding="utf-8")
                        body = f"// {time.time()}\n{script}".encode("utf-8")
                    elif path.endswith("/update-during-installation-worker.py"):
                        headers = [
                            ("Content-Type", "application/javascript"),
                            ("Cache-Control", "max-age=0"),
                        ]
                        body = (
                            f"// {random.random()}\n"
                            "importScripts('update-during-installation-worker.js');"
                        ).encode("ascii")
                    elif path.endswith("/import-scripts-version.py"):
                        # Match the upstream delay so update checks see new bytes.
                        if stopping.wait(0.1):
                            self.close_connection = True
                            return
                        version = (datetime.now() - datetime(1970, 1, 1)).total_seconds()
                        body = f'version = "{version}";\n'.encode("ascii")
                    elif path.endswith("/import-scripts-get.py"):
                        body = ('%s = "%s";\n' % (
                            params["output"][0], params["msg"][0],
                        )).encode("latin-1")
                    elif path.endswith("/import-scripts-echo.py"):
                        directory = path.rsplit("/", 2)[-2]
                        suffix = f" ({directory}/)" if directory in ("subdir", "scope2") else ""
                        body = ('echo_output = "%s%s";\n' % (
                            params["msg"][0], suffix,
                        )).encode("latin-1")
                    else:
                        mode = params["Mode"][0]
                        count = fetch_stash.increment(params["Key"][0], path=parsed.path)
                        extra_body = ""
                        if count == 2:
                            if mode == "bad_mime_type":
                                headers[-1] = ("Content-Type", "text/html")
                            elif mode == "not_found":
                                status = 404
                                headers = [("Content-Type", "text/plain")]
                            elif mode == "redirect":
                                status = 301
                                location = unquote(params.get("Redirect", ["empty.js"])[0])
                                headers.append(("Location", location))
                            elif mode == "syntax_error":
                                extra_body = "badsyntax(isbad;"
                            elif mode == "throw_install":
                                extra_body = (
                                    "addEventListener('install', function(e) { "
                                    "throw new Error('boom'); });"
                                )
                        if status == 404:
                            body = b"Page not found"
                        elif status == 301:
                            body = f"/* {count} */".encode("ascii")
                        else:
                            body = f"/* {count} */ {extra_body}".encode("utf-8")
                if not 100 <= status <= 599:
                    raise ValueError("invalid response status")
                for _, value in headers:
                    if "\r" in value or "\n" in value:
                        raise ValueError("invalid response header")
                    value.encode("latin-1")
            except OSError:
                self.send_error(500)
                return
            except (KeyError, ValueError, UnicodeError):
                self.send_error(400)
                return
            self._send_bytes(
                None, body, emit_body=self.command != "HEAD",
                extra_headers=headers, status_code=status, cache_control=None,
            )

        def _serve_fetch_preflight_resource(
            self, path: str, query: str, *, emit_body: bool
        ) -> None:
            connection_headers = []
            # Neither upstream handler reads the upload. Respond immediately
            # and close unread-body connections instead of waiting for EOF.
            if (self.headers.get("Transfer-Encoding") is not None
                    or self.headers.get("Content-Length", "0").strip() not in {"", "0"}):
                self.close_connection = True
                connection_headers.append(("Connection", "close"))
            params = parse_qs(query, keep_blank_values=True, encoding="latin-1")
            stash_path = urlsplit(self.path).path
            try:
                if path.endswith("/clean-stash.py"):
                    # These handlers use the complete request path, whereas
                    # the abort helpers explicitly share a directory namespace.
                    removed = fetch_stash.take(params["token"][0], path=stash_path)
                    self._send_bytes(None, b"1" if removed is not None else b"0",
                                     emit_body=emit_body, extra_headers=connection_headers)
                    return

                headers = [*connection_headers, ("Content-Type", "text/plain")]
                for origin in params.get("origin", ["*"])[0].split(", "):
                    headers.append(("Access-Control-Allow-Origin", origin))
                token = params.get("token", [None])[0]
                if "clear-stash" in params:
                    removed = fetch_stash.take(token, path=stash_path)
                    self._send_bytes(None, b"1" if removed is not None else b"0",
                                     emit_body=emit_body, extra_headers=headers)
                    return
                if "credentials" in params:
                    headers.append(("Access-Control-Allow-Credentials", "true"))
                data = {"control_request_headers": "", "preflight": "0", "preflight_referrer": ""}
                if self.command == "OPTIONS":
                    if "Access-Control-Request-Method" not in self.headers:
                        self._send_bytes("application/json", b"ERROR: No access-control-request-method in preflight!",
                                         emit_body=emit_body, extra_headers=connection_headers, status_code=400)
                        return
                    if self.headers.get("Accept", "") != "*/*":
                        self._send_bytes("application/json", b"ERROR: Invalid access in preflight!",
                                         emit_body=emit_body, extra_headers=connection_headers, status_code=400)
                        return
                    if "control_request_headers" in params:
                        data["control_request_headers"] = self.headers.get("Access-Control-Request-Headers")
                    for param, field in (("max_age", "Access-Control-Max-Age"),
                                         ("allow_headers", "Access-Control-Allow-Headers"),
                                         ("allow_methods", "Access-Control-Allow-Methods")):
                        if param in params:
                            headers.append((field, params[param][0]))
                    status = int(params.get("preflight_status", ["200"])[0])
                    data.update(preflight="1", preflight_referrer=self.headers.get("Referer", ""),
                                preflight_user_agent=self.headers.get("User-Agent", ""))
                    if token:
                        fetch_stash.put(token, data, path=stash_path)
                    self._send_bytes(None, b"", emit_body=emit_body, extra_headers=headers, status_code=status)
                    return

                if token:
                    data = fetch_stash.take(token, path=stash_path) or data
                if ("checkUserAgentHeaderInPreflight" in params
                        and self.headers.get("User-Agent") != data["preflight_user_agent"]):
                    self._send_bytes(None, b"ERROR: No user-agent header in preflight",
                                     emit_body=emit_body, extra_headers=headers, status_code=400)
                    return
                headers.extend([
                    ("Access-Control-Expose-Headers", "x-did-preflight, x-control-request-headers, x-referrer, x-preflight-referrer, x-origin"),
                    ("x-did-preflight", data["preflight"]),
                ])
                if data["control_request_headers"] is not None:
                    headers.append(("x-control-request-headers", data["control_request_headers"]))
                headers.extend([
                    ("x-preflight-referrer", data["preflight_referrer"]),
                    ("x-referrer", self.headers.get("Referer", "")),
                    ("x-origin", self.headers.get("Origin", "")),
                ])
                if token:
                    fetch_stash.put(token, data, path=stash_path)
                self._send_bytes(None, b"", emit_body=emit_body, extra_headers=headers)
            except (KeyError, ValueError, TypeError):
                self.send_error(500)

        def _serve_fetch_redirect_resource(self, query: str, *, emit_body: bool) -> None:
            connection_headers = []
            if (self.headers.get("Transfer-Encoding") is not None
                    or self.headers.get("Content-Length", "0").strip() not in {"", "0"}):
                # A query status or an ordinary OPTIONS response never reads
                # the upload in upstream redirect.py. Do not wait for EOF.
                self.close_connection = True
                connection_headers.append(("Connection", "close"))
            if unquote(urlsplit(self.path).path) == "/fetch/api/resources/redirect-empty-location.py":
                self._send_bytes(
                    None, b"", emit_body=emit_body, status_code=302,
                    extra_headers=[*connection_headers, ("Location", "")],
                    cache_control=None,
                )
                return
            params = parse_qs(query, keep_blank_values=True, encoding="latin-1")
            stash_path = urlsplit(self.path).path
            headers = [*connection_headers, ("Content-Type", "text/plain"), ("Pragma", "no-cache")]
            if "Origin" in self.headers:
                headers.extend([
                    ("Access-Control-Allow-Origin", self.headers.get("Origin", "")),
                    ("Access-Control-Allow-Credentials", "true"),
                ])
            else:
                headers.append(("Access-Control-Allow-Origin", "*"))
            token = params.get("token", [None])[0]
            data = {"count": 0, "preflight": "0"}
            try:
                if "token" in params:
                    data = fetch_stash.take(token, path=stash_path) or data
                if self.command == "OPTIONS":
                    if "allow_headers" in params:
                        headers.append(("Access-Control-Allow-Headers", params["allow_headers"][0]))
                    data["preflight"] = "1"
                    if "redirect_preflight" not in params:
                        if token:
                            fetch_stash.put(token, data, path=stash_path)
                        self._send_bytes(None, b"", emit_body=emit_body, extra_headers=headers,
                                         cache_control="no-cache")
                        return

                status = 302
                if "redirect_status" in params:
                    status = int(params["redirect_status"][0].encode("latin-1"))
                elif self.command not in {"GET", "HEAD"}:
                    # wptserve's CGI input is bounded by Content-Length even
                    # when Transfer-Encoding is also present.
                    body = self._read_content_length_request_body(ignore_transfer_encoding=True)
                    if body is None:
                        return
                    form_status = _fetch_redirect_form_status(
                        self.command, self.headers.get("Content-Type"), body
                    )
                    if form_status is not None:
                        status = int(form_status.encode("latin-1"))
                data["count"] += 1
                if "location" in params:
                    location = params["location"][0]
                    if "simple" not in params and urlparse(location).scheme in {"", "http", "https"}:
                        location += "&" if "?" in location else "?"
                        location += urlencode({name: values[0] for name, values in params.items()})
                        location += "&count=" + str(data["count"])
                    headers.append(("Location", location))
                if "redirect_referrerpolicy" in params:
                    headers.append(("Referrer-Policy", params["redirect_referrerpolicy"][0]))
                if "delay" in params:
                    time.sleep(float(params["delay"][0].encode("latin-1")) / 1000)
                if token:
                    fetch_stash.put(token, data, path=stash_path)
                    if "max_count" in params and data["count"] > int(params["max_count"][0].encode("latin-1")):
                        # Upstream returns a plain body instead of its tuple;
                        # none of the redirect/CORS headers survive that return.
                        self._send_bytes(None, str(data["count"] - 1).encode(), emit_body=emit_body,
                                         extra_headers=connection_headers, cache_control=None)
                        return
                self._send_bytes(None, b"", emit_body=emit_body, extra_headers=headers,
                                 status_code=status, cache_control="no-cache")
            except (KeyError, ValueError, TypeError, OverflowError):
                self.send_error(500)

        def _serve_fetch_inspect_headers(self, query: str, *, emit_body: bool) -> None:
            try:
                status_code = _pipe_response_status(query) or 200
            except WptPipeError:
                self.send_error(500, "Invalid WPT pipe")
                return
            headers = _inspect_headers_response_headers(query, list(self.headers.items()))
            # The upstream handler only reads headers. Return immediately and
            # close connections with unread uploads, as for redirect fixtures.
            if (self.headers.get("Transfer-Encoding") is not None
                    or self.headers.get("Content-Length", "0").strip() not in {"", "0"}):
                self.close_connection = True
                headers.append(("Connection", "close"))
            self._send_bytes(
                "text/plain", b"", emit_body=emit_body, extra_headers=headers,
                status_code=status_code,
            )

        def _serve_nosniff_javascript(self, query: str, *, emit_body: bool) -> None:
            content_type, body = _nosniff_javascript_response(query)
            self.send_response(200)
            self.send_header("X-Content-Type-Options", "nosniff")
            self.send_header("Content-Length", str(len(body)))
            if content_type is not None:
                self.send_header("Content-Type", content_type)
            self.end_headers()
            if emit_body:
                try:
                    self.wfile.write(body)
                except (BrokenPipeError, ConnectionResetError):
                    return

        def _serve_xhr_delay(self, query: str, *, emit_body: bool) -> None:
            delay_seconds = _wpt_delay_seconds(query)
            if delay_seconds is None:
                self.send_error(400)
                return
            time.sleep(delay_seconds)
            self._send_bytes(
                "text/plain",
                b"TEST_DELAY",
                emit_body=emit_body,
                extra_headers=[
                    ("Access-Control-Allow-Origin", "*"),
                    ("Access-Control-Allow-Methods", "YO"),
                ],
            )

        def _serve_script_with_content_type(self, query: str, *, emit_body: bool) -> None:
            params = parse_qs(query, keep_blank_values=True, encoding="latin-1")
            directory = wpt_root / "html/semantics/scripting-1/the-script-element"
            try:
                filename = params["fn"][0]
                content_type = params["ct"][0]
                source = (directory / filename).resolve()
                source.relative_to(wpt_root.resolve())
                body = source.read_bytes()
            except (KeyError, OSError, ValueError):
                self.send_error(400, "Not enough parameters or file not found")
                return
            self._send_bytes(
                None, body, emit_body=emit_body,
                extra_headers=[("Content-Type", content_type)],
            )

        def _serve_delayed_module_script(self, query: str, *, emit_body: bool) -> None:
            delay_seconds = _wpt_delay_seconds(query)
            if delay_seconds is None:
                self.send_error(400)
                return
            time.sleep(delay_seconds)
            self._send_bytes(
                "text/javascript",
                b"export let delayedLoaded = true;",
                emit_body=emit_body,
            )

        def __getattr__(self, name: str) -> Callable[[], None]:
            if name.startswith("do_"):
                path = unquote(urlsplit(getattr(self, "path", "")).path)
                if path in SERVICE_WORKER_REQUEST_RESOURCE_PATHS:
                    return self._serve_service_worker_request_resource
                if path == COMMON_ECHO_PATH:
                    return self._serve_common_echo_resource
                if path == COMMON_SLOW_PATH:
                    return self._serve_common_slow_resource
                if path == COMMON_REDIRECT_PATH:
                    return self._serve_common_redirect_resource
                if path == IFRAME_STASH_PATH:
                    return self._serve_iframe_stash_resource
                if path in REMOTE_CONTEXT_RESOURCE_PATHS:
                    return self._serve_remote_context_resource
                if path == PRELOAD_COUNT_PATH:
                    return self._serve_preload_count_resource
                if path == FETCH_EMPTY_LOCATION_PATH:
                    return self._serve_empty_location_resource
                if path == FETCH_CONTENT_TYPE_PATH:
                    return self._serve_content_type_resource
                if path == "/resource-timing/resources/cors-ahem.py":
                    return self._serve_resource_timing_font
                if path in DOCUMENT_CHARSET_FIXTURES:
                    return self._serve_document_charset_resource
                if path == NAVIGATION_SECOND_VISIT_PATH:
                    return self._serve_navigation_second_visit
                if path in SERVICE_WORKER_SCRIPT_RESOURCE_PATHS:
                    return self._serve_service_worker_script_resource
                if path in XHR_RESOURCE_PATHS:
                    return self._serve_xhr_method
                if path in FETCH_PREFLIGHT_RESOURCE_PATHS | FETCH_REDIRECT_RESOURCE_PATHS | FETCH_RANGE_RESOURCE_PATHS | {
                    FETCH_INSPECT_HEADERS_PATH
                }:
                    return self._serve_fetch_resource_method
            raise AttributeError(name)

        def _read_content_length_request_body(self, *, ignore_transfer_encoding: bool = False) -> bytes | None:
            if not ignore_transfer_encoding and self.headers.get("Transfer-Encoding") is not None:
                self._reject_request_body(400)
                return None
            length_str = self.headers.get("Content-Length")
            if length_str is None:
                return b""
            try:
                length = int(length_str)
            except ValueError:
                self._reject_request_body(400)
                return None
            if length < 0:
                self._reject_request_body(400)
                return None
            if length > MAX_REQUEST_BODY_BYTES:
                self._reject_request_body(413)
                return None
            try:
                raw = self.rfile.read(length)
            except (BrokenPipeError, ConnectionResetError, OSError):
                self.close_connection = True
                return None
            if len(raw) != length:
                self.close_connection = True
                return None
            return raw

        def _serve_common_redirect_resource(self) -> bool:
            parsed = urlsplit(self.path)
            if unquote(parsed.path) != COMMON_REDIRECT_PATH:
                return False
            # This handler responds without reading uploads, including OPTIONS.
            self.close_connection = True
            params = parse_qs(parsed.query, keep_blank_values=True, encoding="latin-1")
            status = 302
            try:
                status = int(params.get("status", ["302"])[0].encode("latin-1"))
            except ValueError:
                pass
            if "location" not in params:
                self.send_error(500)
                return True
            headers = [("Connection", "close"), ("Location", params["location"][0])]
            origin = self.headers.get("Origin")
            if "enable-cors" in params and origin:
                headers.extend([
                    ("Content-Type", "text/plain"),
                    ("Access-Control-Allow-Origin", origin),
                    ("Access-Control-Allow-Credentials", "true"),
                ])
            self.send_response(status)
            for name, value in headers:
                self.send_header(name, value)
            self.end_headers()
            return True

        def _serve_empty_location_resource(self, *, emit_body: bool = True) -> bool:
            if unquote(urlparse(self.path).path) != FETCH_EMPTY_LOCATION_PATH:
                return False
            # The upstream handler ignores request data and responds immediately.
            # Close the connection so an unfinished upload is never another request.
            self.close_connection = True
            self._send_bytes(
                None, b"", emit_body=emit_body, status_code=302,
                extra_headers=[("Connection", "close"), ("Location", "")],
                cache_control=None,
            )
            return True

        def _xhr_request_url(self) -> str:
            if self.path.startswith("http://"):
                return self.path
            authority = self.headers.get("Host")
            if authority is None:
                authority = _url_host_literal(str(self.server.server_address[0]))
            if urlsplit("//" + authority).port is None:
                authority += ":" + str(self.server.server_address[1])
            return f"http://{authority}{self.path}"

        def _serve_xhr_bad_chunk_encoding(self) -> None:
            # The upstream explicit writer sends these bytes even for HEAD.
            # Use raw framing so clients receive data before a decoding error.
            self.close_connection = True
            self.protocol_version = self.request_version
            try:
                if stopping.wait(0.1):
                    return
                self.send_response(200)
                self.send_header("Transfer-Encoding", "chunked")
                self.send_header("Content-Type", "text/plain")
                self.send_header("X-Content-Type-Options", "nosniff")
                self.send_header("Connection", "close")
                self.end_headers()
                self.wfile.flush()
                if stopping.wait(0.1):
                    return
                for _ in range(5):
                    self.wfile.write(b"a\r\nTEST_CHUNK\r\n")
                    self.wfile.flush()
                    if stopping.wait(0.1):
                        return
                self.wfile.write(b"garbage")
                self.wfile.flush()
            except OSError:
                # Clients may abort once they receive a partial response.
                return

        def _serve_fetch_range_resource(
            self, path: str, query: str, *, emit_body: bool
        ) -> None:
            if not self._consume_request_body():
                return
            params = parse_qs(query, keep_blank_values=True, encoding="latin-1")
            stash_path = "/fetch/range/"
            try:
                if path.endswith("/stash-take.py"):
                    body = json.dumps(fetch_stash.take(params["key"][0], path=stash_path)).encode("ascii")
                    self._send_bytes("application/json", body, emit_body=emit_body, cache_control=None)
                    return
                if self.command == "OPTIONS":
                    self._send_bytes("text/plain", b"Preflight not accepted",
                                     emit_body=emit_body, status_code=404, cache_control=None)
                    return

                range_header = ", ".join(self.headers.get_all("Range", []))
                range_key = params.get("range-received-key", [""])[0]
                encoding_key = params.get("accept-encoding-key", [""])[0]
                if range_key and range_header:
                    fetch_stash.put(range_key, "range-header-received", path=stash_path, overwrite=True)
                if encoding_key:
                    fetch_stash.put(encoding_key, ", ".join(self.headers.get_all("Accept-Encoding", [])),
                                    path=stash_path, overwrite=True)

                # Match long-wav.py's 8 kHz, 8-bit mono, five-minute response,
                # including its header-inclusive Content-Length convention.
                total_length = 8000 * 300
                wav_header = struct.pack(
                    "<4sI4s4sIHHIIHH4sI", b"RIFF", 36 + total_length, b"WAVE",
                    b"fmt ", 16, 1, 1, 8000, 8000, 1, 8, b"data", total_length,
                )
                remaining = total_length
                initial = wav_header
                status = 200
                headers = [
                    ("Content-Type", "audio/wav"),
                    ("Accept-Ranges", "bytes"),
                    ("Cache-Control", "no-cache"),
                    ("Access-Control-Allow-Origin", ", ".join(self.headers.get_all("Origin", []))),
                ]
                match = re.search(r"^bytes=(\d*)-(\d*)$", range_header)
                if match:
                    start = int(match[1])
                    end = int(match[2]) if match[2] else 0
                    remaining = end + 1 - start if end else total_length - start
                    initial = wav_header[start:]
                    if remaining < len(initial):
                        initial = initial[:remaining]
                    status = 206
                    headers.append(("Content-Range", f"bytes {start}-{end or total_length - 1}/{total_length}"))
            except (KeyError, ValueError):
                self.send_error(500)
                return

            self.close_connection = True
            try:
                self.send_response(status)
                for name, value in headers:
                    self.send_header(name, value)
                self.send_header("Content-Length", str(remaining))
                self.end_headers()
                self.wfile.flush()
                if not emit_body:
                    return
                self.wfile.write(initial)
                self.wfile.flush()
                remaining -= len(initial)
                while remaining > 0 and not stopping.is_set():
                    size = min(remaining, 8000)
                    self.wfile.write(b"\0" * size)
                    self.wfile.flush()
                    remaining -= size
                    if stopping.wait(0.5):
                        break
            except OSError:
                pass  # Upstream ends its stream when a write reports disconnect.

        def _serve_navigation_second_visit(self) -> None:
            if not self._consume_request_body():
                return
            params = parse_qs(urlsplit(self.path).query, keep_blank_values=True, encoding="latin-1")
            stash_path = NAVIGATION_SECOND_VISIT_PATH.rsplit("/", 1)[0] + "/"
            status, content_type, body = 400, None, b""
            headers: list[tuple[str, str]] = []
            cache_control = None
            try:
                key = params["id"][0]
                if self.command == "POST":
                    fetch_stash.put(key, params["action"][0], path=stash_path)
                    status = 204
                elif self.command == "GET":
                    action = fetch_stash.take(key, path=stash_path)
                    if action is None:
                        status, content_type, body = 200, "text/html", b"initial page"
                        cache_control = "no-store"
                    elif action in ("204", "205"):
                        status = int(action)
                    elif action == "download":
                        status, content_type, body = 200, "text/plain", b"some text to download"
                        headers.append(("Content-Disposition", "attachment"))
            except (KeyError, ValueError):
                self.send_error(500)
                return
            self._send_bytes(
                content_type, body, emit_body=self.command != "HEAD",
                status_code=status, extra_headers=headers, cache_control=cache_control,
            )

        def _serve_fetch_abort_resource(
            self, path: str, query: str, *, emit_body: bool
        ) -> None:
            if not self._consume_request_body():
                return
            if path.endswith("/infinite-slow-response.py"):
                self._serve_fetch_infinite_response(query, emit_body=emit_body)
                return
            params = parse_qs(query, keep_blank_values=True, encoding="latin-1")
            headers = [("Access-Control-Allow-Origin", "*")]
            try:
                if path.endswith("/stash-take.py"):
                    body = json.dumps(fetch_stash.take(params["key"][0])).encode("ascii")
                    headers.append(("Content-Type", "application/json"))
                elif self.command == "OPTIONS":
                    headers.extend([
                        ("Access-Control-Allow-Methods", "*"),
                        ("Access-Control-Allow-Headers", "*"),
                    ])
                    body = b"done"
                else:
                    allowed = True
                    if "disallow_cross_origin" in params:
                        headers = []
                        if params["mode"][0] != "no-cors":
                            # Preserve the upstream handler's required query
                            # fields, including its trailing-space guard.
                            if "frame_origin " not in params:
                                raise ValueError("Missing frame_origin guard")
                            frame_origin = (
                                params["frame_origin"][0].encode("latin-1").decode("utf-8")
                            )
                            host_origin = f"http://{self.headers.get('Host', '')}"
                            allowed = frame_origin == host_origin
                    if allowed:
                        fetch_stash.put(params["key"][0], params["value"][0])
                    body = b"done" if allowed else b"not stashing for cors request"
            except (KeyError, ValueError):
                self.send_error(500)
                return
            self.send_response(200)
            for name, value in headers:
                self.send_header(name, value)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            if emit_body:
                self.wfile.write(body)

        def _serve_fetch_infinite_response(self, query: str, *, emit_body: bool) -> None:
            params = parse_qs(query, keep_blank_values=True)
            state_key = params.get("stateKey", [""])[0]
            abort_key = params.get("abortKey", [""])[0]
            try:
                for key in (state_key, abort_key):
                    if key:
                        uuid.UUID(key)
            except ValueError:
                self.send_error(500)
                return
            if state_key:
                fetch_stash.put(state_key, "open", overwrite=True)
            self.close_connection = True
            try:
                self.send_response(200)
                self.send_header("Content-Type", "text/plain")
                self.send_header("Connection", "close")
                self.end_headers()
                self.wfile.flush()
                if not emit_body:
                    return
                self.wfile.write(b"." * 2048)
                self.wfile.flush()
                while not stopping.is_set():
                    self.wfile.write(b".")
                    self.wfile.flush()
                    if abort_key and fetch_stash.take(abort_key):
                        break
                    stopping.wait(0.01)
            except OSError:
                # The state changes when the actual streaming write fails.
                pass
            finally:
                if state_key:
                    fetch_stash.put(state_key, "closed", overwrite=True)

        def _serve_fetch_trickle(self, query: str, *, emit_body: bool) -> None:
            params = parse_qs(query, keep_blank_values=True)
            delay = _wpt_delay_seconds(query)
            try:
                count = int(params.get("count", ["50"])[0])
            except ValueError:
                self.send_error(500)
                return
            if delay is None:
                self.send_error(500)
                return
            # Upstream reads the upload before delaying the response headers.
            if not self._consume_request_body():
                return
            self.close_connection = True
            try:
                time.sleep(delay)
                self.send_response(200)
                if "notype" not in params:
                    self.send_header("Content-Type", "text/plain")
                # Like wptserve's explicit writer, delimit the body by EOF.
                # Flush each chunk so readers can consume it before EOF.
                self.send_header("Connection", "close")
                self.end_headers()
                self.wfile.flush()
                if not emit_body:
                    return
                time.sleep(delay)
                for _ in range(count):
                    self.wfile.write(b"TEST_TRICKLE\n")
                    self.wfile.flush()
                    time.sleep(delay)
            except (BrokenPipeError, ConnectionResetError, OSError):
                return

        def _serve_json_then_js(self, query: str, *, emit_body: bool) -> None:
            params = parse_qs(query, keep_blank_values=True, encoding="latin-1")
            try:
                count = fetch_stash.increment(params["key"][0], path=JSON_THEN_JS_PATH)
            except (KeyError, ValueError):
                self.send_error(400, "Not enough parameters")
                return
            if count == 1:
                content_type, body = "text/json", b'{"hello": "world"}'
            else:
                content_type, body = "application/javascript", b"export default 'hello';"
            self._send_bytes(content_type, body, emit_body=emit_body, cache_control=None)

        def _serve_script_load_error_events(
            self, query: str, *, emit_body: bool, json_module: bool = False,
        ) -> None:
            params = parse_qs(query, keep_blank_values=True)
            test = params.get("test", [""])[0]
            if re.fullmatch(r"[a-zA-Z0-9_]+", test) is None:
                self.send_error(500 if json_module else 400)
                return
            if "_load" in test:
                status = 200
                prefix = 'import "./module.json" with { type: "json"};' if json_module else '"use strict";'
                body = f'{prefix} {test}.executed = true;'
            else:
                # The JSON fixture serves a valid module whose dependency
                # fetch fails; the classic fixture itself returns 404.
                status = 200 if json_module else 404
                prefix = 'import "./not_found.json" with { type: "json"};' if json_module else '"use strict";'
                body = (
                    f'{prefix} {test}.test.step(function() {{ '
                    'assert_unreached("404 script should not be executed"); });'
                )
            self._send_bytes(
                "text/javascript", body.encode("ascii"),
                emit_body=emit_body, status_code=status,
            )

        def _serve_fetch_status(self, query: str, *, emit_body: bool) -> None:
            try:
                status, text, content_type, body = _fetch_status_response(query)
            except ValueError:
                self.send_error(500)
                return
            self._send_bytes(
                content_type,
                body,
                emit_body=emit_body,
                status_code=status,
                status_text=text,
                extra_headers=[("X-Request-Method", self.command)],
            )

        def _send_bytes(
            self,
            content_type: str | None,
            body: bytes,
            *,
            emit_body: bool,
            extra_headers: list[tuple[str, str]] | None = None,
            status_code: int = 200,
            status_text: str | None = None,
            cache_control: str | None = "no-store",
            auto_content_length: bool = True,
        ) -> None:
            if content_type is None:
                header_block = list(extra_headers or [])
            else:
                content_type, extra_headers = _response_content_type_and_extra_headers(
                    content_type,
                    extra_headers,
                )
                header_block = _static_response_header_block(content_type, extra_headers)
            self.send_response(status_code, status_text)
            for name, value in header_block:
                self.send_header(name, value)
            if auto_content_length and not _headers_include(header_block, "Content-Length"):
                self.send_header("Content-Length", str(len(body)))
            if cache_control is not None and not _headers_include(header_block, "Cache-Control"):
                self.send_header("Cache-Control", cache_control)
            self.end_headers()
            if emit_body:
                declared_length = next(
                    (
                        value
                        for name, value in header_block
                        if name.lower() == "content-length"
                    ),
                    None,
                )
                if declared_length is not None:
                    try:
                        length = int(declared_length)
                    except ValueError:
                        length = len(body)
                    if 0 <= length < len(body):
                        body = body[:length]
                try:
                    self.wfile.write(body)
                except (BrokenPipeError, ConnectionResetError):
                    return

        def _serve_csp_report(self, query: str, *, emit_body: bool = True) -> None:
            params = dict(parse_qsl(query, keep_blank_values=True))
            report_id = params.get("reportID")
            if not report_id:
                self.send_error(400)
                return
            if self.command == "GET":
                op = params.get("op", "")
                if op in ("", "retrieve_report"):
                    timeout = _float_query_param(params, "timeout", 0.5)
                    min_count = _int_query_param(params, "min_count", 1)
                    retain = "retain" in params
                    reports = report_store.retrieve_reports(
                        report_id,
                        timeout=timeout,
                        min_count=min_count,
                        retain=retain,
                    )
                    self._send_bytes(
                        "application/json; charset=utf-8",
                        json.dumps(reports).encode("utf-8"),
                        emit_body=emit_body,
                    )
                    return
                if op == "retrieve_cookies":
                    self._send_bytes(
                        "application/json; charset=utf-8",
                        b'{"reportCookies":"None"}',
                        emit_body=emit_body,
                    )
                    return
                if op == "retrieve_count":
                    body = json.dumps(
                        {"report_count": report_store.retrieve_count(report_id)}
                    ).encode("utf-8")
                    self._send_bytes(
                        "application/json; charset=utf-8",
                        body,
                        emit_body=emit_body,
                    )
                    return
                self.send_error(400)
                return

            if self.command != "POST":
                self.send_error(405)
                return
            length_str = self.headers.get("Content-Length") or "0"
            try:
                length = int(length_str)
            except ValueError:
                self.send_error(400)
                return
            if length <= 0 or length > 16 * 1024 * 1024:
                self.send_error(413)
                return
            try:
                raw = self.rfile.read(length)
                payload = json.loads(raw.decode("utf-8", errors="replace"))
            except (OSError, ValueError, UnicodeDecodeError):
                self.send_error(400)
                return
            if isinstance(payload, dict) and payload.get("op") == "DELETE":
                report_ids = payload.get("reportIDs")
                if not isinstance(report_ids, list):
                    self.send_error(400)
                    return
                report_store.clear([str(report_id) for report_id in report_ids])
                self._send_bytes(
                    "text/plain; charset=utf-8",
                    b"reports cleared",
                    emit_body=emit_body,
                )
                return
            reports = payload if isinstance(payload, list) else [payload]
            normalized_reports = [
                report for report in reports if isinstance(report, dict)
            ]
            content_type = self.headers.get("Content-Type", "")
            for report in normalized_reports:
                report.setdefault("metadata", {})["content_type"] = content_type
            report_store.append_reports(report_id, normalized_reports)
            self._send_bytes(
                "text/plain; charset=utf-8",
                b"Recorded report",
                emit_body=emit_body,
                extra_headers=[("Access-Control-Allow-Origin", "*")],
            )

        def _harness_timeout_multiplier(self, path: str, query: str) -> float:
            case_key = _case_key_from_request(path, query)
            multipliers = getattr(
                self.server,
                "wpt_harness_timeout_multipliers",
                {},
            )
            if isinstance(multipliers, dict):
                value = multipliers.get(case_key)
                if value is not None:
                    return _valid_timeout_multiplier(value)
            return _valid_timeout_multiplier(
                getattr(self.server, "wpt_harness_timeout_multiplier", 1.0)
            )

        def _serve_xhr_method(self) -> None:
            self._serve_xhr_resource(emit_body=self.command != "HEAD")

        def _serve_xhr_resource(self, *, emit_body: bool) -> bool:
            parsed = urlsplit(self.path)
            path = unquote(parsed.path)
            if path not in XHR_RESOURCE_PATHS:
                return False
            if path == "/xhr/resources/bad-chunk-encoding.py":
                self._serve_xhr_bad_chunk_encoding()
                return True
            upload_consumed = False
            cache_control = "no-store"
            try:
                if path == "/xhr/resources/requri.py":
                    params = parse_qs(parsed.query, keep_blank_values=True)
                    uri = self._xhr_request_url() if "full" in params else self.path
                    status, reason, headers, body = 200, None, [], uri.encode("utf-8")
                elif path == "/xhr/resources/infinite-redirects.py":
                    params = parse_qs(parsed.query, keep_blank_values=True, encoding="latin-1")
                    page = "default" if params.get("page", [None])[0] == "alternate" else "alternate"
                    redirect_type = 301 if params.get("type", [None])[0] == "301" else 302
                    mix = int(params.get("mix", [None])[0] == "1")
                    if mix:
                        redirect_type = 302 if redirect_type == 301 else 301
                    request_url = urlsplit(self._xhr_request_url())
                    location = urlunsplit((
                        request_url.scheme, request_url.netloc, request_url.path,
                        f"page={page}&type={redirect_type}&mix={mix}", "",
                    ))
                    # Upstream returns 301 regardless of the next URL's `type`.
                    status, reason = 301, None
                    headers = [("Pragma", "no-cache"), ("Location", location)]
                    cache_control = "no-cache"
                    body = ("Hello guest. You have been redirected to " + location).encode("utf-8")
                elif path == "/xhr/resources/headers.py":
                    status, reason, body = 200, None, b"TEST"
                    headers = [
                        ("Content-Type", "text/plain"),
                        ("X-Custom-Header", "test"),
                        ("Set-Cookie", "test"),
                        ("Set-Cookie2", "test"),
                        ("X-Custom-Header-Empty", ""),
                        ("X-Custom-Header-Comma", "1"),
                        ("X-Custom-Header-Comma", "2"),
                        # Upstream writes the UTF-8 bytes for an ellipsis.
                        # send_header encodes its string argument as Latin-1.
                        ("X-Custom-Header-Bytes", "\u00e2\u0080\u00a6"),
                    ]
                elif path == "/xhr/resources/inspect-headers.py":
                    status, reason = 200, None
                    headers, body = _xhr_inspect_headers_fixture_response(
                        parsed.query, list(self.headers.raw_items())
                    )
                elif path == "/xhr/resources/echo-headers.py":
                    status, reason = 200, None
                    headers = [("Content-Type", "text/plain")]
                    # wptserve exposes the same HTTPMessage as raw_headers.
                    body = str(self.headers).encode("utf-8")
                elif path == "/xhr/resources/corsenabled.py":
                    params = parse_qs(parsed.query, keep_blank_values=True, encoding="latin-1")
                    if "delay" in params:
                        time.sleep(int(params["delay"][0]))
                    request_body = self._read_content_length_request_body()
                    if request_body is None:
                        return True
                    upload_consumed = True
                    status, reason, body = 200, None, b"Test"
                    headers = [
                        ("Access-Control-Allow-Origin", "*"),
                        ("Access-Control-Allow-Credentials", "true"),
                        ("Access-Control-Allow-Methods", "GET, POST, PUT, FOO"),
                        ("Access-Control-Allow-Headers", "x-test, x-foo"),
                        ("Access-Control-Expose-Headers",
                         "x-request-method, x-request-content-type, x-request-query, "
                         "x-request-content-length, x-request-data"),
                    ]
                    if "safelist_content_type" in params:
                        headers.append(("Access-Control-Allow-Headers", "content-type"))
                    headers.extend([
                        ("X-Request-Method", self.command),
                        ("X-Request-Query", parsed.query or "NO"),
                        ("X-Request-Content-Length", self.headers.get("Content-Length", "NO")),
                        ("X-Request-Content-Type", self.headers.get("Content-Type", "NO")),
                        ("X-Request-Data", request_body.decode("latin-1")),
                    ])
                elif path == "/xhr/resources/access-control-basic-put-allow.py":
                    status, reason, body = 200, None, b""
                    headers = [("Content-Type", "text/plain")]
                    cache_control = None
                    if self.command in {"OPTIONS", "PUT"}:
                        origin = self.headers.get("Origin")
                        if origin is None:
                            raise ValueError("upstream handler requires Origin")
                        headers.extend([
                            ("Access-Control-Allow-Credentials", "true"),
                            ("Access-Control-Allow-Origin", origin),
                        ])
                        if self.command == "OPTIONS":
                            headers.append(("Access-Control-Allow-Methods", "PUT"))
                        else:
                            request_body = self._read_content_length_request_body()
                            if request_body is None:
                                return True
                            upload_consumed = True
                            body = b"PASS: Cross-domain access allowed.\n" + request_body
                    else:
                        body = b"Wrong method: " + self.command.encode("latin-1")
                elif path == "/xhr/resources/access-control-preflight-request-allow-headers-returns-star.py":
                    status, reason, headers, body = 200, None, [], b""
                    cache_control = None
                    if self.command == "OPTIONS":
                        headers = [
                            ("Access-Control-Allow-Origin", "*"),
                            ("Access-Control-Allow-Headers", "*"),
                        ]
                    elif self.command == "GET":
                        headers = [("Access-Control-Allow-Origin", "*")]
                        if self.headers.get("X-Test"):
                            headers.append(("Content-Type", "text/plain"))
                            body = b"PASS"
                        else:
                            status = 400
                elif path == "/xhr/resources/content.py":
                    cache_control = None
                    params = parse_qs(parsed.query, keep_blank_values=True, encoding="latin-1")
                    if "content" in params:
                        body = params["content"][0].encode("latin-1")
                    else:
                        body = self._read_content_length_request_body()
                        if body is None:
                            return True
                        upload_consumed = True
                    content_type = "text/plain"
                    if "response_charset_label" in params:
                        content_type += ";charset=" + params["response_charset_label"][0]
                    status, reason = 200, None
                    headers = [
                        ("Content-Type", content_type),
                        ("X-Request-Method", self.command),
                        ("X-Request-Query", parsed.query or "NO"),
                        ("X-Request-Content-Length", self.headers.get("Content-Length", "NO")),
                        ("X-Request-Content-Type", self.headers.get("Content-Type", "NO")),
                    ]
                elif path == "/xhr/resources/echo-content-type.py":
                    cache_control = None
                    status, reason = 200, None
                    headers = [("Content-Type", "text/plain")]
                    body = self.headers.get("Content-Type", "").encode("latin-1")
                elif path == "/xhr/resources/status.py":
                    status, reason, content_type, body = _fetch_status_response(parsed.query)
                    headers = [
                        ("Content-Type", content_type),
                        ("X-Request-Method", self.command),
                    ]
                elif path == "/xhr/resources/last-modified.py":
                    source = wpt_root / "xhr/resources/well-formed.xml"
                    modified = formatdate(source.stat().st_mtime, usegmt=True)
                    body = source.read_text(encoding="utf-8").encode("utf-8")
                    status, reason = 200, None
                    headers = [
                        ("Content-Type", "application/xml"),
                        ("Last-Modified", modified),
                    ]
                elif path in XHR_DOCUMENT_FIXTURES:
                    cache_control = None
                    content_type, body = XHR_DOCUMENT_FIXTURES[path]
                    status, reason = 200, None
                    headers = [("Content-Type", content_type)]
                else:
                    status, reason, headers, body, delay = _xhr_redirect_fixture_response(
                        parsed.path, parsed.query
                    )
                    if delay is not None:
                        time.sleep(delay)
            except (ValueError, KeyError, OverflowError, OSError):
                self.send_error(500)
                return True
            # Close connections with unread uploads so early responses and
            # redirects do not wait for the request body to finish.
            if path in {
                "/xhr/resources/echo-content-type.py", "/xhr/resources/echo-headers.py"
            } or not upload_consumed and (
                self.headers.get("Transfer-Encoding") is not None
                or self.headers.get("Content-Length", "0").strip() not in {"", "0"}
            ):
                self.close_connection = True
                headers.append(("Connection", "close"))
            self._send_bytes(
                None,
                body,
                emit_body=emit_body,
                extra_headers=headers,
                status_code=status,
                status_text=reason,
                cache_control=cache_control,
                auto_content_length=(
                    path != "/xhr/resources/echo-content-type.py" or "Content-Type" in self.headers
                ),
            )
            return True

    return WptHandler


def _wpt_window_js_wrapper_html(
    script_path: str,
    script_source: str,
    *,
    query: str = "",
) -> str:
    script_src = html_escape(_wpt_script_js_source_url(script_path, query), quote=True)
    meta_scripts = _wpt_any_meta_script_tags(script_path, script_source)
    return (
        '<!doctype html><meta charset="utf-8">'
        '<script src="/resources/testharness.js"></script>'
        '<script src="/resources/testharnessreport.js"></script>'
        '<body><div id="log"></div>'
        f'{meta_scripts}<script src="{script_src}"></script>'
    )


def _wpt_dedicated_worker_js_wrapper_html(
    script_path: str,
    *,
    query: str = "",
) -> str:
    return _wpt_worker_wrapper_html(
        script_path, query=query_without_script_js_wrapper(query)
    )


def _wpt_script_js_source_url(script_path: str, query: str) -> str:
    script_url = "/" + script_path.lstrip("/")
    script_query = query_without_script_js_wrapper(query)
    if script_query:
        script_url = f"{script_url}?{script_query}"
    return script_url


def _wpt_any_window_wrapper_html(
    script_path: str,
    script_source: str,
    *,
    query: str = "",
) -> str:
    script_src = html_escape(_wpt_any_script_url(script_path, query), quote=True)
    meta_scripts = _wpt_any_meta_script_tags(script_path, script_source)
    return (
        '<!doctype html><meta charset="utf-8">'
        "<script>"
        "self.GLOBAL={"
        "isWindow:function(){return true;},"
        "isWorker:function(){return false;},"
        "isShadowRealm:function(){return false;}"
        "};"
        "</script>"
        '<script src="/resources/testharness.js"></script>'
        '<script src="/resources/testharnessreport.js"></script>'
        "<body><div id=\"log\"></div>"
        f"{meta_scripts}<script src=\"{script_src}\"></script>"
    )


def _wpt_any_dedicated_worker_wrapper_html(
    script_path: str,
    script_source: str,
    *,
    query: str = "",
) -> str:
    return _wpt_worker_wrapper_html(
        any_js_worker_script_path(script_path),
        query=query_without_any_js_wrapper(query),
        long_timeout=parse_any_js_meta(script_source).timeout_multiplier > 1.0,
    )


def _wpt_worker_wrapper_html(
    worker_path: str,
    *,
    query: str,
    long_timeout: bool = False,
) -> str:
    worker_src = urlunsplit(("", "", "/" + worker_path.lstrip("/"), query, ""))
    worker_url = json.dumps(worker_src).replace("<", "\\u003c")
    timeout_meta = '<meta name="timeout" content="long">' if long_timeout else ""
    return (
        '<!doctype html><meta charset="utf-8">'
        f"{timeout_meta}"
        '<script src="/resources/testharness.js"></script>'
        '<script src="/resources/testharnessreport.js"></script>'
        "<body><div id=\"log\"></div>"
        "<script>"
        f"fetch_tests_from_worker(new Worker({worker_url}));"
        "</script>"
    )


def _wpt_any_dedicated_worker_wrapper_js(
    script_path: str,
    script_source: str,
) -> str:
    script_src = "/" + script_path.lstrip("/")
    meta_imports = _wpt_any_meta_import_scripts(script_path, script_source)
    return (
        "self.GLOBAL={\n"
        "  isWindow:function(){return false;},\n"
        "  isWorker:function(){return true;},\n"
        "  isShadowRealm:function(){return false;},\n"
        "};\n"
        'importScripts("/resources/testharness.js");\n'
        f"{meta_imports}"
        f'importScripts("{_js_string_escape(script_src)}");\n'
        "done();\n"
    )


def _wpt_any_script_url(script_path: str, query: str) -> str:
    script_url = "/" + script_path.lstrip("/")
    script_query = query_without_any_js_wrapper(query)
    if script_query:
        script_url = f"{script_url}?{script_query}"
    return script_url


def _wpt_any_meta_script_tags(script_path: str, script_source: str) -> str:
    tags = []
    for reference in _extract_wpt_meta_script_references(script_source):
        script_url = _resolve_wpt_static_script_url(script_path, reference)
        if script_url is None:
            continue
        tags.append(f'<script src="{html_escape(script_url, quote=True)}"></script>')
    return "".join(tags)


def _wpt_any_meta_import_scripts(script_path: str, script_source: str) -> str:
    imports = []
    for reference in _extract_wpt_meta_script_references(script_source):
        script_url = _resolve_wpt_static_script_url(script_path, reference)
        if script_url is None:
            continue
        imports.append(f'importScripts("{_js_string_escape(script_url)}");\n')
    return "".join(imports)


def _js_string_escape(value: str) -> str:
    return value.replace("\\", "\\\\").replace('"', '\\"')


def _extract_wpt_meta_script_references(source: str) -> list[str]:
    references = []
    for line in source.splitlines():
        line = line.lstrip()
        if not line.startswith("//"):
            break
        meta = line.removeprefix("//").lstrip()
        if not meta.startswith("META:"):
            break
        value = meta.removeprefix("META:").strip()
        if value.startswith("script="):
            reference = value.removeprefix("script=").strip()
            if reference:
                references.append(reference)
    return references


def _resolve_wpt_static_script_url(script_path: str, reference: str) -> str | None:
    parts = urlsplit(reference)
    if parts.scheme or parts.netloc:
        return None
    if parts.path.startswith("/"):
        joined_path = parts.path
    else:
        base_parts = script_path.lstrip("/").split("/")[:-1]
        joined_path = "/" + "/".join([*base_parts, parts.path])
    resolved_path = _normalize_root_relative_path(joined_path)
    if resolved_path is None:
        return None
    return urlunsplit(("", "", resolved_path, parts.query, parts.fragment))


def _normalize_root_relative_path(path: str) -> str | None:
    resolved_parts = []
    for part in path.split("/"):
        if not part or part == ".":
            continue
        if part == "..":
            if not resolved_parts:
                return None
            resolved_parts.pop()
            continue
        resolved_parts.append(part)
    return "/" + "/".join(resolved_parts)


class ResultsStore:
    """Thread-safe per-case-path latest-payload store with wait-for-result."""

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._cv = threading.Condition(self._lock)
        self._payloads: dict[str, dict] = {}

    def clear(self, case_path: str) -> None:
        with self._cv:
            self._payloads.pop(case_path, None)

    def put(self, case_path: str, payload: dict) -> None:
        with self._cv:
            self._payloads[case_path] = payload
            self._cv.notify_all()

    def get(self, case_path: str) -> dict | None:
        with self._cv:
            return self._payloads.get(case_path)

    def wait_for_final(self, case_path: str, timeout: float) -> dict | None:
        """Block up to ``timeout`` seconds for a payload whose ``source`` is final
        (completion-callback / done-hook / done-hook-late). Returns ``None`` if
        timeout elapses without a final payload.
        """

        deadline = time.monotonic() + timeout
        with self._cv:
            while True:
                payload = self._payloads.get(case_path)
                if payload is not None:
                    src = payload.get("source")
                    if src in ("completion-callback", "done-hook", "done-hook-late"):
                        return payload
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    return None
                self._cv.wait(timeout=remaining)


class WptFixtureServer:
    """Serve ``wpt_root`` over loopback + optional global IPv6.

    Use as a context manager. ``base_url`` is the loopback URL all engines
    can use; ``external_base_url`` is the global IPv6 URL for engines that
    refuse loopback fixtures (Obscura).
    """

    def __init__(self, wpt_root: Path, *, primary_hostname: str = "localhost") -> None:
        self.primary_hostname = primary_hostname.encode("idna").decode("ascii").lower()
        if self.primary_hostname != "localhost" and not self.primary_hostname.endswith(".localhost"):
            raise ValueError("loopback fixture hostname must be localhost or a .localhost subdomain")
        self.wpt_root = wpt_root.resolve()
        if not self.wpt_root.exists():
            raise RuntimeError(f"WPT root does not exist: {self.wpt_root}")
        if not (self.wpt_root / "resources" / "testharness.js").exists():
            raise RuntimeError(
                f"WPT root missing resources/testharness.js: {self.wpt_root}"
            )
        self.results = ResultsStore()
        self.csp_reports = CspReportStore()
        self.fetch_stash = FetchStash()
        self._stopping = threading.Event()
        handler_cls = _make_handler(
            self.wpt_root, self.results, self.csp_reports,
            self.fetch_stash, self._stopping,
        )
        self.external_host = _global_ipv6_address()
        self.tls = FixtureCertificateAuthority(
            self.primary_hostname, self.external_host,
            additional_hostnames=(WPT_MIXED_CONTENT_HOSTNAME,),
        )
        self._listeners: list[ThreadingHTTPServer] = []
        self._listener_threads: list[threading.Thread] = []

        def listener(
            host: str, name: str, *, port: int = 0, secure: bool = False,
        ) -> tuple[ThreadingHTTPServer, threading.Thread]:
            if secure:
                cls = _Ipv6ThreadingHTTPSServer if ":" in host else _FixtureThreadingHTTPSServer
                httpd = cls((host, port), handler_cls, context=self.tls.context)
            else:
                cls = _Ipv6ThreadingHTTPServer if ":" in host else _FixtureThreadingHTTPServer
                httpd = cls((host, port), handler_cls)
            self._listeners.append(httpd)
            thread = threading.Thread(
                target=httpd.serve_forever,
                kwargs={"poll_interval": 0.05} if secure else {},
                name=name, daemon=True,
            )
            self._listener_threads.append(thread)
            return httpd, thread

        try:
            self.httpd, self.thread = listener("127.0.0.1", "moli-benchmark-wpt-fixture")
            self.alternate_httpd, self.alternate_thread = listener("127.0.0.1", "moli-benchmark-wpt-fixture-alt-port")
            self.httpsd, self.https_thread = listener("127.0.0.1", "moli-benchmark-wpt-fixture-tls", secure=True)
            self.alternate_httpsd, self.alternate_https_thread = listener("127.0.0.1", "moli-benchmark-wpt-fixture-tls-alt", secure=True)
            self.port = int(self.httpd.server_address[1])
            self.alternate_port = int(self.alternate_httpd.server_address[1])
            self.https_port = int(self.httpsd.server_address[1])
            self.alternate_https_port = int(self.alternate_httpsd.server_address[1])
            # A .localhost hostname can resolve to either loopback address.
            # Both listeners serve the same origin and share fixture state.
            if socket.has_ipv6:
                try:
                    for thread, port, secure in (
                        (self.thread, self.port, False),
                        (self.alternate_thread, self.alternate_port, False),
                        (self.https_thread, self.https_port, True),
                        (self.alternate_https_thread, self.alternate_https_port, True),
                    ):
                        listener("::1", f"{thread.name}-ipv6", port=port, secure=secure)
                except OSError as error:
                    if error.errno not in (
                        errno.EADDRNOTAVAIL, errno.EAFNOSUPPORT, errno.EPROTONOSUPPORT,
                    ):
                        raise
            for httpd in self._listeners:
                self._configure_httpd_defaults(
                    httpd, primary_port=self.port, alternate_port=self.alternate_port,
                    https_port=self.https_port, alternate_https_port=self.alternate_https_port,
                    primary_hostname=self.primary_hostname,
                )
            self.external_httpd = self.external_alternate_httpd = self.external_remote_httpd = None
            self.external_httpsd = self.external_alternate_httpsd = self.external_remote_httpsd = None
            self.external_thread = self.external_alternate_thread = self.external_remote_thread = None
            self.external_https_thread = self.external_alternate_https_thread = self.external_remote_https_thread = None
            self.external_port = self.external_alternate_port = self.external_remote_port = None
            self.external_https_port = self.external_alternate_https_port = self.external_remote_https_port = None
            if self.external_host is not None:
                start = len(self._listeners)
                try:
                    for secure, suffix in [(False, "http"), (True, "https")]:
                        for prefix in ["external", "external_alternate", "external_remote"]:
                            httpd, thread = listener(self.external_host, f"moli-benchmark-wpt-{prefix}-{suffix}", secure=secure)
                            setattr(self, prefix + ("_httpsd" if secure else "_httpd"), httpd)
                            setattr(self, prefix + ("_https_thread" if secure else "_thread"), thread)
                            setattr(self, prefix + ("_https_port" if secure else "_port"), int(httpd.server_address[1]))
                    for httpd in self._listeners[start:]:
                        self._configure_httpd_defaults(
                            httpd, primary_port=self.external_port,
                            alternate_port=self.external_alternate_port,
                            remote_port=self.external_remote_port,
                            https_port=self.external_https_port,
                            alternate_https_port=self.external_alternate_https_port,
                            remote_https_port=self.external_remote_https_port,
                            primary_hostname=_url_host_literal(self.external_host),
                        )
                except OSError:
                    for httpd in self._listeners[start:]:
                        httpd.server_close()
                    del self._listeners[start:]
                    del self._listener_threads[start:]
                    self.external_host = None
                    for secure in [False, True]:
                        for prefix in ["external", "external_alternate", "external_remote"]:
                            for ending in (["_httpsd", "_https_thread", "_https_port"] if secure else ["_httpd", "_thread", "_port"]):
                                setattr(self, prefix + ending, None)
        except BaseException:
            for httpd in self._listeners:
                httpd.server_close()
            self.tls.close()
            raise

    @property
    def base_url(self) -> str:
        return f"http://{self.primary_hostname}:{self.port}"

    @property
    def https_base_url(self) -> str:
        return f"https://{self.primary_hostname}:{self.https_port}"

    @property
    def alternate_https_base_url(self) -> str:
        return f"https://{self.primary_hostname}:{self.alternate_https_port}"

    @property
    def external_https_base_url(self) -> str | None:
        if self.external_host is None or self.external_https_port is None:
            return None
        return f"https://[{self.external_host}]:{self.external_https_port}"

    @property
    def external_base_url(self) -> str | None:
        if self.external_host is None or self.external_port is None:
            return None
        return f"http://[{self.external_host}]:{self.external_port}"

    @property
    def external_alternate_base_url(self) -> str | None:
        if self.external_host is None or self.external_alternate_port is None:
            return None
        return f"http://[{self.external_host}]:{self.external_alternate_port}"

    @property
    def external_remote_base_url(self) -> str | None:
        if self.external_host is None or self.external_remote_port is None:
            return None
        return f"http://[{self.external_host}]:{self.external_remote_port}"

    @property
    def alternate_base_url(self) -> str:
        return f"http://{self.primary_hostname}:{self.alternate_port}"

    def loopback_host_resolutions(self) -> tuple[str, ...]:
        """Resolve the fixture's template hostnames directly to its local listeners."""
        hostnames = {"localhost"}
        for base in (self.primary_hostname, _WPT_ALTERNATE_HOSTNAME, WPT_MIXED_CONTENT_HOSTNAME):
            hostnames.update(prefix.decode("ascii") + base for prefix in _WPT_SUBDOMAIN_PREFIXES.values())
        ports = (self.port, self.alternate_port, self.https_port, self.alternate_https_port)
        return tuple(f"{host}:{port}:127.0.0.1" for host in sorted(hostnames) for port in ports)

    def _configure_httpd_defaults(
        self, httpd: ThreadingHTTPServer, *, primary_port: int, alternate_port: int,
        https_port: int, alternate_https_port: int, remote_port: int | None = None,
        remote_https_port: int | None = None, primary_hostname: str | None = None,
    ) -> None:
        if remote_port is None:
            remote_port = alternate_port
        if remote_https_port is None:
            remote_https_port = alternate_https_port
        if primary_hostname is None:
            primary_hostname = _url_host_literal(str(httpd.server_address[0]))
        for name, value in {
            "wpt_primary_port": primary_port, "wpt_alternate_port": alternate_port,
            "wpt_remote_port": remote_port, "wpt_https_port": https_port,
            "wpt_alternate_https_port": alternate_https_port,
            "wpt_remote_https_port": remote_https_port,
            "wpt_primary_hostname": primary_hostname,
            "wpt_request_scheme": "https" if isinstance(httpd, _FixtureThreadingHTTPSServer) else "http",
            "wpt_harness_timeout_multiplier": 1.0,
            "wpt_harness_timeout_multipliers": {},
        }.items():
            setattr(httpd, name, value)

    def url_for_case(
        self, case_path: str, *, external: bool = False, mixed_content: bool = False,
    ) -> str:
        # This is the authored WPT transport flag, not a change to the case.
        secure = ".https." in urlsplit(case_path).path
        if mixed_content:
            scheme, port = ("https", self.https_port) if secure else ("http", self.port)
            base = f"{scheme}://{WPT_MIXED_CONTENT_HOSTNAME}:{port}"
        elif secure:
            base = self.external_https_base_url if external and self.external_https_base_url else self.https_base_url
        else:
            base = self.external_base_url if external and self.external_base_url else self.base_url
        return f"{base}/{self._navigation_path(case_path).lstrip('/')}"

    def _navigation_path(self, case_path: str) -> str:
        page = generated_script_page(case_path)
        parts = urlsplit(page)
        if page == case_path:
            if parts.path.endswith(".any.html") and _is_any_js_window_wrapper_request(parts.query):
                marker = ANY_JS_WINDOW_QUERY_NAME
            elif parts.path.endswith(".window.html") and _is_window_js_window_wrapper_request(parts.query):
                marker = WINDOW_JS_WINDOW_QUERY_NAME
            else:
                return page
            parts = parts._replace(query=query_without_wrapper(parts.query, marker))
            page = parts.geturl()
        if not parts.query:
            return page
        source = generated_wrapper_source(parts.path.lstrip("/"))
        if source is None:
            return page
        file_path = (self.wpt_root / source).resolve()
        if not file_path.is_relative_to(self.wpt_root):
            return page
        try:
            with file_path.open(encoding="utf-8", errors="ignore") as stream:
                variants = parse_any_js_meta(stream.read(200_000)).variants
        except OSError:
            return page

        # Existing case lists encode query values for their stable identifiers.
        # Recover the original META spelling when that encoding is unambiguous.
        matching_queries = set()
        for variant in variants:
            suffix = variant if variant.startswith(("?", "#")) else "?" + variant
            declared = urlsplit(source + suffix)
            if declared.fragment != parts.fragment:
                continue
            if declared.query == parts.query:
                return page
            if legacy_variant_query(declared.query) == parts.query:
                matching_queries.add(declared.query)
        if len(matching_queries) == 1:
            return parts._replace(query=matching_queries.pop()).geturl()
        return page

    def set_harness_timeout_multipliers(
        self,
        case_multipliers: dict[str, float],
        *,
        default_multiplier: float = 1.0,
    ) -> None:
        normalized = {}
        for case_path, multiplier in case_multipliers.items():
            value = _valid_timeout_multiplier(multiplier)
            normalized[_normalize_harness_case_key(case_path)] = value
            normalized[_normalize_harness_case_key(self._navigation_path(case_path))] = value
        for httpd in self._listeners:
            if httpd is None:
                continue
            setattr(
                httpd,
                "wpt_harness_timeout_multiplier",
                _valid_timeout_multiplier(default_multiplier),
            )
            setattr(httpd, "wpt_harness_timeout_multipliers", normalized)

    def __enter__(self) -> "WptFixtureServer":
        for thread in self._listener_threads:
            thread.start()
        time.sleep(0.025)
        return self

    def __exit__(self, exc_type: object, exc: object, tb: object) -> None:
        self._stopping.set()
        for httpd in self._listeners:
            httpd.shutdown()
            httpd.server_close()
        for thread in self._listener_threads:
            thread.join(timeout=2)
        self.tls.close()
