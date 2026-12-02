from __future__ import annotations

import json
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from pathlib import Path
from unittest.mock import patch

from moli_benchmark.wpt_cross.__main__ import (
    CASE_LIST_FILES,
    WPT_CROSS_PARALLELISM,
    _build_parser,
    _deduplicate_cases,
    _is_full_case_list_run,
    _write_repo_case_lists,
    main,
)
from moli_benchmark.wpt_cross.any_js import ANY_JS_WINDOW_GLOBAL
from moli_benchmark.wpt_cross.build_partial import main as build_partial_main
from moli_benchmark.wpt_cross.case_set import (
    ANY_JS_WINDOW_QUERY,
    DEFAULT_EXCLUDE_DIR_PREFIXES,
    LAYOUT_PROFILE_DIR_PREFIXES,
    WINDOW_JS_WINDOW_QUERY,
    FuzzyTolerance,
    ReftestReference,
    WptCase,
    any_js_window_case_path,
    enumerate_cases,
    enumerate_reftest_cases,
    explicit_case,
    explicit_reftest_case,
    parse_any_js_meta,
    window_js_window_case_path,
)
from moli_benchmark.wpt_cross.render_html import render_html
from moli_benchmark.wpt_cross.results import (
    LAYOUT_VIEWPORT,
    CaseResult,
    EngineRunResult,
    case_result_to_dict,
)
from moli_benchmark.wpt_cross.scheduler import FIXED_RUN_SHUFFLE_SEED, build_run_schedule
from moli_benchmark.wpt_cross.upstream import UpstreamCase


class WptCrossTestCase(unittest.TestCase):
    def _run_wpt_cross_with_fake_moli(
        self,
        *,
        output_dir: Path,
        known_failures: Path,
        case_status: str,
        failure_message: str = "expected 555 but got 100",
        allow_missing_known_failures: bool = False,
        extra_args: list[str] | None = None,
    ) -> int:
        test = UpstreamCase("/known.html", "testharness")
        passed = case_status == "pass"
        result = EngineRunResult(
            "moli", "/tmp/moli", "sha", "0.1.0", "wptrunner:moli", None,
            cases=[CaseResult(
                "known.html", test.test_id, case_status, 1.0,
                harness_status=0,
                harness_message=None if passed else "Harness completed with a tracked message",
                subtests_total=1,
                subtests_pass=int(passed),
                subtests_fail=int(not passed),
                failures=[] if passed else [{"name": "subtest", "message": failure_message}],
            )],
        )
        args = [
            "--wpt-root", "/tmp/wpt",
            "--engine", "moli",
            "--output-dir", str(output_dir),
            "--known-failures", str(known_failures),
        ]
        if allow_missing_known_failures:
            args.append("--allow-missing-known-failures")
        if extra_args is not None:
            args.extend(extra_args)
        with (
            patch("moli_benchmark.wpt_cross.__main__.enumerate_cases", return_value=[WptCase("known.html")]),
            patch("moli_benchmark.wpt_cross.__main__.upstream_cases", return_value={"known.html": test}),
            patch("moli_benchmark.wpt_cross.__main__.run_upstream_on_cases", return_value=result),
            patch("moli_benchmark.wpt_cross.__main__.REPO_CASE_LIST_DIR", output_dir.parent / "repo-case-lists"),
            redirect_stdout(StringIO()),
            redirect_stderr(StringIO()),
        ):
            return main(args)


__all__ = [name for name in globals() if not name.startswith("__")]
