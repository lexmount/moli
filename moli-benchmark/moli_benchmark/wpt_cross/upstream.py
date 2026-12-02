"""Run the selected cross-engine cases through upstream wptrunner."""

from __future__ import annotations

import base64
import json
import os
import shutil
import subprocess
import sys
from collections import Counter, defaultdict
from dataclasses import dataclass
from pathlib import Path
from urllib.parse import urlsplit

from ..config import chrome_binary, clear_proxy_env, moli_binary
from ..versions import _run, sha256_file
from .any_js import generated_script_page, legacy_variant_query
from .case_set import WptCase, _iter_manifest_leaves, _manifest_test_url
from .results import (
    HARNESS_STATUS_NAMES,
    MAX_FAILURE_MESSAGE_CHARS,
    MAX_RECORDED_FAILURES,
    TEST_STATUS_NAMES,
    CaseResult,
    EngineRunResult,
    Viewport,
    _artifact_case_directory,
)

PRODUCTS = {"moli", "chrome"}
TEST_TYPES = ("testharness", "reftest", "crashtest")
HARNESS_STATUS_CODES = {name: code for code, name in HARNESS_STATUS_NAMES.items()}
SUBTEST_STATUS_CODES = {name: code for code, name in TEST_STATUS_NAMES.items()}
RESULT_STATUSES = {
    "OK": "pass",
    "PASS": "pass",
    "FAIL": "fail",
    "PRECONDITION_FAILED": "fail",
    "TIMEOUT": "timeout",
    "EXTERNAL-TIMEOUT": "timeout",
    "CRASH": "crash",
    "SKIP": "skip",
    "ERROR": "error",
    "INTERNAL-ERROR": "error",
}


@dataclass(frozen=True)
class UpstreamCase:
    test_id: str
    test_type: str


def runner_python(wpt_root: Path) -> Path:
    executable = Path("Scripts/python.exe") if sys.platform == "win32" else Path("bin/python")
    for venv in ("_venv3", ".venv-moli"):
        candidate = wpt_root / venv / executable
        if candidate.is_file():
            return candidate
    return Path(sys.executable)


def upstream_cases(wpt_root: Path, cases: list[WptCase]) -> dict[str, UpstreamCase]:
    path = wpt_root / "MANIFEST.json"
    try:
        items = json.loads(path.read_text(encoding="utf-8"))["items"]
    except (OSError, ValueError, KeyError) as error:
        raise RuntimeError(f"cannot load the WPT manifest {path}: {error}") from error

    pages = {case.case_path: generated_script_page(case.case_path) for case in cases}
    wanted = set(pages.values())
    exact: dict[str, UpstreamCase] = {}
    aliases: dict[str, set[UpstreamCase]] = defaultdict(set)
    for test_type in TEST_TYPES:
        for source, leaf in _iter_manifest_leaves(items.get(test_type, {})):
            for entry in leaf[1:]:
                page = _manifest_test_url(source, entry[0])
                if page is None:
                    continue
                test = UpstreamCase(f"/{page}", test_type)
                if page in wanted:
                    exact[page] = test
                if source.endswith(".js") and "?" in page:
                    parts = urlsplit(page)
                    legacy = parts._replace(query=legacy_variant_query(parts.query)).geturl()
                    if legacy in wanted:
                        aliases[legacy].add(test)

    for alias, matches in aliases.items():
        if alias not in exact and len(matches) == 1:
            exact[alias] = next(iter(matches))
    return {path: exact[page] for path, page in pages.items() if page in exact}


def _result_from_report(case: WptCase, test: UpstreamCase, entry: dict) -> CaseResult:
    observed = entry["status"]
    status = RESULT_STATUSES[observed]
    subtests = entry.get("subtests", [])
    counts = Counter(subtest["status"] for subtest in subtests)
    failures = [subtest for subtest in subtests if subtest["status"] != "PASS"]
    harness = test.test_type == "testharness"
    if harness and (observed == "ERROR" or (observed == "OK" and failures)):
        status = "fail"
    return CaseResult(
        case_path=case.case_path,
        url=test.test_id,
        status=status,
        duration_ms=entry.get("duration"),
        harness_status=HARNESS_STATUS_CODES.get(observed) if harness else None,
        harness_message=entry.get("message") if harness else None,
        subtests_total=len(subtests),
        subtests_pass=counts["PASS"],
        subtests_fail=counts["FAIL"] + counts["PRECONDITION_FAILED"],
        subtests_timeout=counts["TIMEOUT"],
        subtests_notrun=counts["NOTRUN"],
        error=entry.get("message") if status != "pass" else None,
        payload_source="wptrunner",
        failures=[
            {
                "name": subtest["name"],
                "status": SUBTEST_STATUS_CODES.get(subtest["status"]),
                "status_name": subtest["status"],
                "message": (subtest.get("message") or "")[:MAX_FAILURE_MESSAGE_CHARS],
            }
            for subtest in failures[:MAX_RECORDED_FAILURES]
        ],
        failure_names=sorted({subtest["name"] for subtest in failures}),
        test_type=test.test_type,
    )


def _read_events(events_path: Path, output_dir: Path, engine: str, cases: list[CaseResult]) -> list[str]:
    failing_reftests = {case.url: case for case in cases if case.test_type == "reftest" and case.status == "fail"}
    order = []
    with events_path.open(encoding="utf-8") as events:
        for line in events:
            event = json.loads(line)
            if event["action"] == "test_start":
                order.append(event["test"])
            if event["action"] != "test_end" or event["test"] not in failing_reftests:
                continue
            screenshots = event.get("extra", {}).get("reftest_screenshots", [])
            if len(screenshots) != 3:
                continue
            test, relation, reference = screenshots
            if not test.get("screenshot") or not reference.get("screenshot"):
                continue
            case = failing_reftests[event["test"]]
            case_dir = _artifact_case_directory(output_dir, engine, case.case_path)
            case_dir.mkdir(parents=True, exist_ok=True)
            paths = [case_dir / "test.png", case_dir / "reference-01.png"]
            for path, screenshot in zip(paths, (test, reference)):
                path.write_bytes(base64.b64decode(screenshot["screenshot"]))
            case.artifacts = {
                "test": paths[0].relative_to(output_dir).as_posix(),
                "references": [{
                    "reference_path": reference["url"],
                    "reference": paths[1].relative_to(output_dir).as_posix(),
                    "relation": relation,
                }],
            }
    return order


def run_upstream_on_cases(
    *,
    engine: str,
    wpt_root: Path,
    python: Path,
    binary_override: str | None,
    chromedriver: str | None,
    cases: list[WptCase],
    scheduled_cases: list[WptCase],
    tests: dict[str, UpstreamCase],
    parallelism: int,
    output_dir: Path,
    viewport: Viewport | None = None,
) -> EngineRunResult:
    wpt_root = wpt_root.resolve()
    output_dir = output_dir.resolve()
    result = EngineRunResult(engine, None, None, None, f"wptrunner:{engine}", None)
    try:
        if engine == "moli":
            binary = moli_binary(binary_override)
        else:
            binary = chrome_binary(binary_override)
            if binary is None:
                raise RuntimeError("install Chrome or pass --chrome-bin")
            chromedriver = chromedriver or shutil.which("chromedriver")
            if not chromedriver:
                raise RuntimeError("install ChromeDriver or pass --chromedriver-bin")
        result.binary = str(binary)
        result.binary_sha256 = sha256_file(binary)
        result.binary_version = _run([str(binary), "--version"])
        report_path = output_dir / f"wptrunner-{engine}.json"
        events_path = output_dir / f"wptrunner-{engine}-events.jsonl"
        groups_path = output_dir / f"wptrunner-{engine}-groups.json"
        log_path = output_dir / f"wptrunner-{engine}.log"
        # A failed startup must not pick up results from an earlier run in the same directory.
        report_path.unlink(missing_ok=True)
        events_path.unlink(missing_ok=True)
        groups: dict[str, list[str]] = defaultdict(list)
        queued: set[str] = set()
        for case in scheduled_cases:
            test = tests.get(case.case_path)
            if test and test.test_id not in queued:
                groups[f"worker-{len(queued) % parallelism}"].append(test.test_id)
                queued.add(test.test_id)
        groups_path.write_text(json.dumps(groups, indent=2) + "\n", encoding="utf-8")
        certs = wpt_root / "tools" / "certs"
        command = [
            str(python.absolute()), str(Path(__file__).with_name("wptrunner_worker.py")),
            str(wpt_root), str(events_path),
            "--product", engine, "--binary", str(binary), "--tests", str(wpt_root),
            "--metadata", str(wpt_root), "--manifest", str(wpt_root / "MANIFEST.json"),
            "--no-manifest-update", "--no-manifest-download", "--headless",
            "--test-types", *sorted({test.test_type for test in tests.values()}),
            "--test-groups", str(groups_path), "--processes", str(parallelism),
            "--ssl-type", "pregenerated", "--ca-cert-path", str(certs / "cacert.pem"),
            "--host-key-path", str(certs / "web-platform.test.key"),
            "--host-cert-path", str(certs / "web-platform.test.pem"),
            "--log-wptreport", str(report_path), "--log-mach", "-",
        ]
        if engine == "chrome":
            command.extend(["--webdriver-binary", str(Path(chromedriver).resolve())])
        elif viewport is not None:
            command.extend(["--moli-viewport", str(viewport.width), str(viewport.height)])
        env = clear_proxy_env(os.environ)
        if sys.platform == "linux":
            # Some WPT cases deliberately use an unavailable hostname.
            env.setdefault("RES_OPTIONS", "attempts:1 timeout:1")
        env["PYTHONDONTWRITEBYTECODE"] = "1"
        with log_path.open("w", encoding="utf-8") as log:
            execution = subprocess.run(
                command, cwd=wpt_root, env=env, stdout=log, stderr=subprocess.STDOUT, check=False,
            )
        result.shutdown_info = {
            "returncode": execution.returncode,
            "log": log_path.name,
            "wptreport": report_path.name,
            "events": events_path.name,
            "groups": groups_path.name,
            "parallelism": parallelism,
        }
        runner_failed = execution.returncode not in {0, 1}
        if not report_path.is_file() or report_path.stat().st_size == 0:
            raise RuntimeError(f"wptrunner exited with status {execution.returncode} without a report; see {log_path}")
        report = json.loads(report_path.read_text(encoding="utf-8"))
        terminal = [entry for entry in report["results"] if entry["status"] in RESULT_STATUSES]
        reported = {entry["test"]: entry for entry in terminal}
        if len(terminal) != len(reported):
            raise RuntimeError(f"wptrunner returned duplicate terminal results; see {log_path}")
        for case in cases:
            test = tests.get(case.case_path)
            if test is None:
                result.cases.append(CaseResult(case.case_path, "", "skip", None, error="not in the WPT manifest", test_type=case.test_type))
            elif test.test_id in reported:
                result.cases.append(_result_from_report(case, test, reported[test.test_id]))
        order = _read_events(events_path, output_dir, engine, result.cases)
        (output_dir / f"wptrunner-{engine}-start-order.txt").write_text(
            "".join(f"{test_id}\n" for test_id in order), encoding="utf-8"
        )
        if runner_failed:
            raise RuntimeError(f"wptrunner exited with status {execution.returncode}; see {log_path}")
        missing = queued - reported.keys()
        if missing:
            raise RuntimeError(f"wptrunner returned no terminal result for {len(missing)} of {len(queued)} tests; see {log_path}")
        if extra := reported.keys() - queued:
            raise RuntimeError(f"wptrunner returned {len(extra)} tests outside the selected groups; see {log_path}")
    except (OSError, RuntimeError, ValueError, KeyError) as error:
        result.setup_error = str(error)
    return result
