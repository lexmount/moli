"""Result records for cross-engine WPT runs."""

from __future__ import annotations

import hashlib
import re
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any


LAYOUT_VIEWPORT_WIDTH = 800
LAYOUT_VIEWPORT_HEIGHT = 600
LAYOUT_DEVICE_SCALE_FACTOR = 1.0


@dataclass(frozen=True)
class Viewport:
    width: int = LAYOUT_VIEWPORT_WIDTH
    height: int = LAYOUT_VIEWPORT_HEIGHT
    device_scale_factor: float = LAYOUT_DEVICE_SCALE_FACTOR


LAYOUT_VIEWPORT = Viewport()


# WPT testharness.js status constants (testharness.js: TestsStatus)
HARNESS_STATUS_OK = 0
HARNESS_STATUS_ERROR = 1
HARNESS_STATUS_TIMEOUT = 2
HARNESS_STATUS_PRECONDITION_FAILED = 3

HARNESS_STATUS_NAMES = {
    HARNESS_STATUS_OK: "OK",
    HARNESS_STATUS_ERROR: "ERROR",
    HARNESS_STATUS_TIMEOUT: "TIMEOUT",
    HARNESS_STATUS_PRECONDITION_FAILED: "PRECONDITION_FAILED",
}

# WPT testharness.js per-test status constants (testharness.js: Test.statuses)
TEST_STATUS_PASS = 0
TEST_STATUS_FAIL = 1
TEST_STATUS_TIMEOUT = 2
TEST_STATUS_NOTRUN = 3
TEST_STATUS_PRECONDITION_FAILED = 4

TEST_STATUS_NAMES = {
    TEST_STATUS_PASS: "PASS",
    TEST_STATUS_FAIL: "FAIL",
    TEST_STATUS_TIMEOUT: "TIMEOUT",
    TEST_STATUS_NOTRUN: "NOTRUN",
    TEST_STATUS_PRECONDITION_FAILED: "PRECONDITION_FAILED",
}

MAX_RECORDED_FAILURES = 40
MAX_FAILURE_MESSAGE_CHARS = 500


@dataclass
class CaseResult:
    case_path: str
    url: str
    status: str  # "pass" | "fail" | "timeout" | "crash" | "error"
    duration_ms: float | None
    harness_status: int | None = None
    harness_message: str | None = None
    subtests_total: int = 0
    subtests_pass: int = 0
    subtests_fail: int = 0
    subtests_timeout: int = 0
    subtests_notrun: int = 0
    error: str | None = None
    console_errors: int = 0
    js_exceptions: int = 0
    payload_source: str | None = None
    failures: list[dict[str, Any]] = field(default_factory=list)
    failure_names: list[str] = field(default_factory=list)
    test_type: str = "testharness"
    reftest_comparisons: list[dict[str, Any]] = field(default_factory=list)
    artifacts: dict[str, Any] = field(default_factory=dict)


@dataclass
class EngineRunResult:
    engine: str
    binary: str | None
    binary_sha256: str | None
    binary_version: str | None
    endpoint: str
    ready_ms: float | None
    cases: list[CaseResult] = field(default_factory=list)
    shutdown_info: dict[str, Any] = field(default_factory=dict)
    setup_error: str | None = None


def _artifact_case_directory(output_dir: Path, engine: str, case_path: str) -> Path:
    slug = re.sub(r"[^A-Za-z0-9._-]+", "-", case_path).strip("-.")
    if not slug:
        slug = "reftest"
    slug = slug[:120]
    digest = hashlib.sha256(case_path.encode("utf-8")).hexdigest()[:12]
    return output_dir / "artifacts" / engine / f"{slug}-{digest}"


def case_result_to_dict(case: CaseResult) -> dict[str, Any]:
    return {
        "case_path": case.case_path,
        "url": case.url,
        "test_type": case.test_type,
        "status": case.status,
        "duration_ms": case.duration_ms,
        "harness_status": case.harness_status,
        "harness_status_name": HARNESS_STATUS_NAMES.get(case.harness_status, None) if case.harness_status is not None else None,
        "harness_message": case.harness_message,
        "subtests": {
            "total": case.subtests_total,
            "pass": case.subtests_pass,
            "fail": case.subtests_fail,
            "timeout": case.subtests_timeout,
            "notrun": case.subtests_notrun,
        },
        "console_errors": case.console_errors,
        "js_exceptions": case.js_exceptions,
        "payload_source": case.payload_source,
        "error": case.error,
        "failures": case.failures,
        "failure_names": case.failure_names,
        "reftest_comparisons": case.reftest_comparisons,
        "artifacts": case.artifacts,
    }


def engine_result_to_dict(result: EngineRunResult) -> dict[str, Any]:
    return {
        "engine": result.engine,
        "binary": result.binary,
        "binary_sha256": result.binary_sha256,
        "binary_version": result.binary_version,
        "endpoint": result.endpoint,
        "ready_ms": result.ready_ms,
        "setup_error": result.setup_error,
        "shutdown": result.shutdown_info,
        "cases": [case_result_to_dict(c) for c in result.cases],
    }
