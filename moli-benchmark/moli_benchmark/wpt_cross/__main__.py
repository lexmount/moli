"""CLI entry point for cross-engine WPT runs.

Usage:

    python -m moli_benchmark.wpt_cross \\
        --wpt-root ../wpt \\
        --engine moli --engine chrome \\
        --output-dir /tmp/moli-wpt-cross \\
        --limit 20

Each benchmark profile runs through upstream wptrunner and emits per-engine
results and a shared matrix.
"""

from __future__ import annotations

import argparse
import json
import sys
import time
from collections import Counter
from pathlib import Path
from typing import Any

from .any_js import normalize_any_js_window_case_path, normalize_script_js_case_path
from .case_set import (
    ANY_JS_GLOBAL_CHOICES,
    LAYOUT_PROFILE_DIR_PREFIXES,
    WptCase,
    enumerate_cases,
    enumerate_reftest_cases,
)
from .audit import audit_matrix, load_known_failure_manifest
from .results import EngineRunResult, LAYOUT_VIEWPORT, MAX_RECORDED_FAILURES, engine_result_to_dict
from .scheduler import build_run_schedule, write_run_schedule
from .upstream import PRODUCTS, run_upstream_on_cases, runner_python, upstream_cases
from ..config import clear_current_proxy_env

REPO_CASE_LIST_DIR = Path(__file__).resolve().parents[2] / "wpt-cross-current"
WPT_CROSS_PARALLELISM = 50


WPT_CROSS_PROFILES = (
    "default",
    "layout-testharness",
    "layout-reftest",
    "layout",
    "all",
)
CASE_LIST_FILES = {
    "pass": "passed-cases.txt",
    "fail": "failed-cases.txt",
    "timeout": "timeout-cases.txt",
    "crash": "crash-cases.txt",
    "harness-stalled": "harness-stalled-cases.txt",
    "error": "error-cases.txt",
    "missing": "missing-cases.txt",
    "other": "other-cases.txt",
}
def _positive_parallelism(value: str) -> int:
    try:
        parsed = int(value)
    except ValueError as error:
        raise argparse.ArgumentTypeError("parallelism must be an integer") from error
    if parsed <= 0:
        raise argparse.ArgumentTypeError("parallelism must be positive")
    return parsed


def _build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="python -m moli_benchmark.wpt_cross",
        description="Run a curated WPT case set across multiple headless engines.",
    )
    parser.add_argument(
        "--wpt-root",
        type=Path,
        required=True,
        help="Path to the upstream WPT checkout (e.g. ../wpt).",
    )
    parser.add_argument(
        "--engine",
        action="append",
        required=True,
        choices=sorted(PRODUCTS),
        help="Engine to run (repeatable). Each engine is launched in turn.",
    )
    parser.add_argument(
        "--output-dir",
        type=Path,
        required=True,
        help="Directory to write per-engine results and matrix.json.",
    )
    parser.add_argument(
        "--limit",
        type=int,
        default=None,
        help="Max number of cases to run (after filter). Useful for smoke runs.",
    )
    parser.add_argument(
        "--profile",
        choices=WPT_CROSS_PROFILES,
        default="default",
        help=(
            "Case profile. 'default' keeps the broad semantic baseline; "
            "'layout-testharness' runs deterministic layout testharness cases; "
            "'layout-reftest' runs manifest-backed screenshot reftests; "
            "'layout' combines both layout profiles; 'all' combines the "
            "default and layout baselines in one matrix. Layout profiles "
            "use a fixed 800x600 viewport at DPR 1 for Moli."
        ),
    )
    parser.add_argument(
        "--dir-prefix",
        action="append",
        default=None,
        help=(
            "Restrict enumeration to a WPT directory prefix (repeatable). "
            "When omitted, the default profile scans the whole WPT tree with "
            "its rendering/layout blacklist, while layout profiles use their "
            "stable CSS directory list."
        ),
    )
    parser.add_argument(
        "--include-tentative",
        action="store_true",
        help=(
            "Include .tentative.* cases during --dir-prefix enumeration. "
            "Default directory enumeration keeps tentative cases out of the "
            "stable broad baseline."
        ),
    )
    parser.add_argument(
        "--any-js-global",
        choices=ANY_JS_GLOBAL_CHOICES,
        default="none",
        help=(
            "Include .any.js cases during --dir-prefix enumeration for the "
            "selected global: window, dedicatedworker, both, or none "
            "(default). The broad baseline includes both supported globals "
            "for IndexedDB, Streams and Compression automatically. Explicit --case path.any.js still "
            "runs the window variant by default."
        ),
    )
    parser.add_argument(
        "--case",
        action="append",
        default=None,
        help=(
            "Run an explicit WPT case path (repeatable). This bypasses the "
            "curated directory filters and is useful for tentative or "
            "testdriver-backed investigations."
        ),
    )
    parser.add_argument(
        "--parallelism",
        type=_positive_parallelism,
        default=WPT_CROSS_PARALLELISM,
        help=(
            "Maximum concurrent engine workers for WPT cases "
            f"(default: {WPT_CROSS_PARALLELISM})."
        ),
    )
    parser.add_argument(
        "--moli-bin",
        type=str,
        default=None,
        help="Override MOLI_BIN.",
    )
    parser.add_argument(
        "--chrome-bin",
        type=str,
        default=None,
        help="Override CHROME_BIN.",
    )
    parser.add_argument(
        "--wptrunner-python",
        type=Path,
        help="Python with upstream WPT dependencies (defaults to the WPT virtualenv).",
    )
    parser.add_argument("--chromedriver-bin", help="ChromeDriver binary for upstream Chrome runs.")
    parser.add_argument(
        "--known-failures",
        type=Path,
        default=None,
        help=(
            "Optional known-failure manifest to audit after writing matrix.json. "
            "This does not rewrite case statuses; it only reports unexpected "
            "failures, changed known-failure shapes, missing expected failures, "
            "and resolved known failures. Any non-empty audit bucket except "
            "known_failures makes the run fail."
        ),
    )
    parser.add_argument(
        "--known-failures-engine",
        choices=sorted(PRODUCTS),
        default=None,
        help=(
            "Engine to audit with --known-failures. Default: manifest engine "
            "field when present, otherwise the first --engine value."
        ),
    )
    parser.add_argument(
        "--allow-missing-known-failures",
        action="store_true",
        help=(
            "Allow --known-failures rules that are absent from this matrix. "
            "Use only with focused --case / small-slice investigations; full "
            "baseline audits should keep the default strict behavior."
        ),
    )
    return parser


def _binary_override_for(engine: str, args: argparse.Namespace) -> str | None:
    return getattr(args, f"{engine}_bin", None)


def _build_matrix(
    cases: list[WptCase],
    engine_results: dict[str, list[dict[str, Any]]],
) -> list[dict[str, Any]]:
    by_engine_case: dict[str, dict[str, dict[str, Any]]] = {
        engine: {case_dict["case_path"]: case_dict for case_dict in engine_cases}
        for engine, engine_cases in engine_results.items()
    }
    matrix = []
    for case in cases:
        row: dict[str, Any] = {
            "case_path": case.case_path,
            "test_type": case.test_type,
            "references": [
                {
                    "reference_path": reference.reference_path,
                    "relation": reference.relation,
                    "fuzzy": (
                        reference.fuzzy.to_dict()
                        if reference.fuzzy is not None
                        else None
                    ),
                }
                for reference in case.references
            ],
            "results": {},
        }
        for engine in engine_results:
            r = by_engine_case[engine].get(case.case_path)
            if r is None:
                row["results"][engine] = {"status": "missing"}
            else:
                row["results"][engine] = {
                    "status": r["status"],
                    "duration_ms": r["duration_ms"],
                    "subtests": r["subtests"],
                    "failures": r.get("failures", []),
                    "failure_names": r.get("failure_names", []),
                    "harness_status_name": r.get("harness_status_name"),
                    "harness_message": r.get("harness_message"),
                    "error": r.get("error"),
                    "test_type": r.get("test_type", case.test_type),
                    "reftest_comparisons": r.get("reftest_comparisons", []),
                    "artifacts": r.get("artifacts", {}),
                }
        matrix.append(row)
    return matrix


def _summarize(matrix: list[dict[str, Any]], engines: list[str]) -> dict[str, Any]:
    summary: dict[str, Any] = {"total": len(matrix), "engines": {}}
    for engine in engines:
        counter: Counter[str] = Counter()
        for row in matrix:
            counter[row["results"][engine]["status"]] += 1
        summary["engines"][engine] = dict(counter)
    return summary


def _primary_case_list_engine(engines: list[str]) -> str:
    return "moli" if "moli" in engines else engines[0]


def _write_case_list(path: Path, cases: list[str]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    content = "".join(f"{case}\n" for case in cases)
    temp_path = path.with_name(f".{path.name}.tmp")
    temp_path.write_text(content, encoding="utf-8")
    temp_path.replace(path)


def _write_repo_case_lists(
    matrix: list[dict[str, Any]],
    engines: list[str],
    *,
    case_list_dir: Path | None = None,
) -> None:
    if case_list_dir is None:
        case_list_dir = REPO_CASE_LIST_DIR
    engine = _primary_case_list_engine(engines)
    cases_by_status: dict[str, list[str]] = {
        status: [] for status in CASE_LIST_FILES
    }
    for row in matrix:
        case_path = str(row.get("case_path", ""))
        status = (
            row.get("results", {})
            .get(engine, {})
            .get("status", "missing")
        )
        bucket = status if status in CASE_LIST_FILES else "other"
        cases_by_status[bucket].append(case_path)

    for status, file_name in CASE_LIST_FILES.items():
        cases = cases_by_status[status]
        cases.sort()
        _write_case_list(case_list_dir / file_name, cases)


def _is_full_case_list_run(args: argparse.Namespace) -> bool:
    return (
        args.profile in {"default", "all"}
        and args.case is None
        and args.dir_prefix is None
        and args.limit is None
        and not args.include_tentative
        and args.any_js_global == "none"
    )
def _recorded_failure_names(result: dict[str, Any]) -> dict[str, str]:
    names: dict[str, str] = {}
    for index, failure in enumerate(result.get("failures", [])):
        if not isinstance(failure, dict):
            continue
        name = failure.get("name")
        if not isinstance(name, str) or not name:
            status = failure.get("status_name") or failure.get("status") or "failure"
            name = f"<unnamed {status} #{index + 1}>"
        message = failure.get("message")
        names[name] = message if isinstance(message, str) else ""
    return names


def _failure_name_set(result: dict[str, Any]) -> set[str]:
    names = result.get("failure_names")
    if isinstance(names, list):
        return {name for name in names if isinstance(name, str)}
    return set(_recorded_failure_names(result))


def _recorded_failure_drift(
    matrix: list[dict[str, Any]],
    engines: list[str],
    *,
    primary: str = "moli",
    max_examples: int = 8,
) -> dict[str, Any]:
    if primary not in engines:
        primary = engines[0] if engines else "moli"
    comparisons = []
    for row in matrix:
        results = row.get("results", {})
        primary_result = results.get(primary, {})
        if not isinstance(primary_result, dict):
            continue
        primary_failure_names = _failure_name_set(primary_result)
        primary_failures = _recorded_failure_names(primary_result)
        for peer in engines:
            if peer == primary:
                continue
            peer_result = results.get(peer, {})
            if not isinstance(peer_result, dict):
                continue
            peer_failure_names = _failure_name_set(peer_result)
            peer_failures = _recorded_failure_names(peer_result)
            primary_only = sorted(primary_failure_names - peer_failure_names)
            peer_only = sorted(peer_failure_names - primary_failure_names)
            message_diffs = sorted(
                name
                for name in set(primary_failures) & set(peer_failures)
                if primary_failures[name] != peer_failures[name]
            )
            if not primary_only and not peer_only and not message_diffs:
                continue
            comparisons.append(
                {
                    "case_path": row.get("case_path", ""),
                    "primary": primary,
                    "peer": peer,
                    "primary_only_count": len(primary_only),
                    "peer_only_count": len(peer_only),
                    "message_diff_count": len(message_diffs),
                    "primary_only_examples": primary_only[:max_examples],
                    "peer_only_examples": peer_only[:max_examples],
                    "message_diff_examples": message_diffs[:max_examples],
                }
            )
    primary_only_count = sum(1 for row in comparisons if row["primary_only_count"] > 0)
    peer_only_count = sum(1 for row in comparisons if row["peer_only_count"] > 0)
    message_diff_count = sum(1 for row in comparisons if row["message_diff_count"] > 0)
    return {
        "primary": primary,
        "failure_name_source": "full_failure_names",
        "recorded_failure_limit_per_engine": MAX_RECORDED_FAILURES,
        "comparison_count": len(comparisons),
        "primary_only_comparison_count": primary_only_count,
        "peer_only_comparison_count": peer_only_count,
        "message_diff_comparison_count": message_diff_count,
        "comparisons": comparisons,
    }


def _is_layout_profile(profile: str) -> bool:
    return profile in {"layout-testharness", "layout-reftest", "layout", "all"}


def _deduplicate_cases(cases: list[WptCase]) -> list[WptCase]:
    by_path: dict[str, WptCase] = {}
    for case in cases:
        current = by_path.get(case.case_path)
        if current is None or case.test_type == "reftest":
            by_path[case.case_path] = case
    return sorted(by_path.values(), key=lambda case: case.case_path)


def _select_cases(args: argparse.Namespace) -> list[WptCase]:
    if args.case:
        return [
            WptCase(normalize_script_js_case_path(normalize_any_js_window_case_path(case_path)))
            for case_path in args.case[:args.limit]
        ]

    requested_prefixes = tuple(args.dir_prefix) if args.dir_prefix else None
    if args.profile == "default":
        return enumerate_cases(
            args.wpt_root,
            dir_prefixes=requested_prefixes,
            include_tentative=args.include_tentative,
            any_js_global=args.any_js_global,
            limit=args.limit,
        )

    cases: list[WptCase] = []
    if args.profile == "all":
        cases.extend(
            enumerate_cases(
                args.wpt_root,
                dir_prefixes=requested_prefixes,
                include_tentative=args.include_tentative,
                any_js_global=args.any_js_global,
            )
        )
    layout_prefixes = requested_prefixes or LAYOUT_PROFILE_DIR_PREFIXES
    if args.profile in {"layout-testharness", "layout", "all"}:
        cases.extend(
            enumerate_cases(
                args.wpt_root,
                dir_prefixes=layout_prefixes,
                include_tentative=args.include_tentative,
                any_js_global=args.any_js_global,
                layout_static_only=True,
            )
        )
    if args.profile in {"layout-reftest", "layout", "all"}:
        cases.extend(
            enumerate_reftest_cases(
                args.wpt_root,
                dir_prefixes=layout_prefixes,
                include_tentative=args.include_tentative,
            )
        )
    cases = _deduplicate_cases(cases)
    if args.limit is not None:
        cases = cases[: args.limit]
    return cases


def _write_engine_run(
    output_dir: Path,
    engine: str,
    result: EngineRunResult,
    schedule_metadata: dict[str, Any],
    engine_started: float,
) -> tuple[list[dict[str, Any]], dict[str, Any]]:
    result.shutdown_info["run_schedule"] = schedule_metadata
    result_dict = engine_result_to_dict(result)
    (output_dir / f"engine-{engine}.json").write_text(
        json.dumps(result_dict, indent=2, sort_keys=True), encoding="utf-8"
    )
    if result.setup_error:
        print(f"[wpt-cross] {engine} setup error: {result.setup_error}", file=sys.stderr)
    return result_dict["cases"], {
        "binary": result_dict.get("binary"),
        "binary_sha256": result_dict.get("binary_sha256"),
        "binary_version": result_dict.get("binary_version"),
        "endpoint": result_dict.get("endpoint"),
        "ready_ms": result_dict.get("ready_ms"),
        "setup_error": result_dict.get("setup_error"),
        "elapsed_seconds": time.perf_counter() - engine_started,
        "run_schedule": schedule_metadata,
    }


def main(argv: list[str] | None = None) -> int:
    clear_current_proxy_env()

    parser = _build_parser()
    args = parser.parse_args(argv)
    output_dir: Path = args.output_dir
    output_dir.mkdir(parents=True, exist_ok=True)
    known_failure_rules: list[dict[str, Any]] | None = None
    known_failure_categories: dict[str, Any] | None = None
    known_failure_engine: str | None = None
    if args.known_failures is not None:
        try:
            known_failure_manifest = load_known_failure_manifest(args.known_failures)
        except Exception as exc:
            print(f"error: {exc}", file=sys.stderr)
            return 2
        known_failure_rules = known_failure_manifest["rules"]
        known_failure_categories = known_failure_manifest.get("categories")
        manifest_engine = known_failure_manifest.get("engine")
        if args.known_failures_engine is not None:
            known_failure_engine = args.known_failures_engine
        elif isinstance(manifest_engine, str) and manifest_engine:
            known_failure_engine = manifest_engine
        else:
            known_failure_engine = args.engine[0]
        if known_failure_engine not in args.engine:
            print(
                "error: --known-failures targets engine "
                f"{known_failure_engine!r}, but selected engines are {args.engine!r}",
                file=sys.stderr,
            )
            return 2

    try:
        cases = _select_cases(args)
        if not cases:
            raise RuntimeError("no WPT cases selected; check --wpt-root, --profile, and --dir-prefix")
        tests = upstream_cases(args.wpt_root, cases)
        if args.case:
            absent = [case.case_path for case in cases if case.case_path not in tests]
            if absent:
                raise RuntimeError(f"case IDs absent from the WPT manifest: {', '.join(absent)}")
        if not tests:
            raise RuntimeError("no selected cases have IDs in the WPT manifest")
        for case in cases:
            if test := tests.get(case.case_path):
                case.test_type = test.test_type
    except RuntimeError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2

    fixed_layout_viewport = _is_layout_profile(args.profile) or any(
        case.test_type == "reftest" for case in cases
    )
    case_list_path = output_dir / "cases.txt"
    case_list_path.write_text("\n".join(c.case_path for c in cases) + "\n", encoding="utf-8")
    scheduled_cases, schedule_metadata = build_run_schedule(
        cases,
        case_path=lambda case: case.case_path,
    )
    schedule_metadata["execution_order"] = "wptrunner-test-groups"
    write_run_schedule(
        output_dir,
        metadata=schedule_metadata,
        scheduled_case_paths=[case.case_path for case in scheduled_cases],
    )

    started_at = time.perf_counter()
    engine_results: dict[str, list[dict[str, Any]]] = {}
    engine_metadata: dict[str, dict[str, Any]] = {}

    for engine in args.engine:
        engine_started = time.perf_counter()
        print(
            f"[wpt-cross] running {engine} through wptrunner on {len(tests)} manifest cases "
            f"with up to {args.parallelism} workers",
            file=sys.stderr,
        )
        result = run_upstream_on_cases(
            engine=engine,
            wpt_root=args.wpt_root,
            python=args.wptrunner_python or runner_python(args.wpt_root),
            binary_override=_binary_override_for(engine, args),
            chromedriver=args.chromedriver_bin,
            cases=cases,
            scheduled_cases=scheduled_cases,
            tests=tests,
            parallelism=args.parallelism,
            output_dir=output_dir,
            viewport=LAYOUT_VIEWPORT if fixed_layout_viewport else None,
        )
        engine_results[engine], engine_metadata[engine] = _write_engine_run(
            output_dir, engine, result, schedule_metadata, engine_started
        )

    matrix = _build_matrix(cases, engine_results)
    summary = _summarize(matrix, list(args.engine))
    summary["profile"] = args.profile
    summary["viewport"] = (
        {
            "width": LAYOUT_VIEWPORT.width,
            "height": LAYOUT_VIEWPORT.height,
            "device_scale_factor": LAYOUT_VIEWPORT.device_scale_factor,
        }
        if fixed_layout_viewport and args.engine == ["moli"]
        else None
    )
    summary["recorded_failure_drift"] = _recorded_failure_drift(matrix, list(args.engine))
    summary["total_elapsed_seconds"] = time.perf_counter() - started_at
    summary["engine_metadata"] = engine_metadata
    summary["run_schedule"] = schedule_metadata
    incomplete = any(info["setup_error"] for info in engine_metadata.values())
    summary["wptrunner"] = {
        "manifest_cases": len(tests),
        "unlisted_cases": len(cases) - len(tests),
    }
    if _is_full_case_list_run(args):
        baseline_engine = _primary_case_list_engine(args.engine)
        if (
            incomplete
            or summary["engines"][baseline_engine].get("missing")
        ):
            print(f"[wpt-cross] incomplete results for {baseline_engine} case lists", file=sys.stderr)
        else:
            case_list_dir = output_dir / "case-lists"
            _write_repo_case_lists(matrix, args.engine, case_list_dir=case_list_dir)
            summary["case_list_dir"] = str(case_list_dir)
            print(f"[wpt-cross] wrote case lists: {case_list_dir}")
            if baseline_engine == "moli":
                _write_repo_case_lists(matrix, args.engine)
                summary["repo_case_list_dir"] = str(REPO_CASE_LIST_DIR)
                print(f"[wpt-cross] refreshed repo case lists: {REPO_CASE_LIST_DIR}")

    known_failure_audit: dict[str, Any] | None = None
    if known_failure_rules is not None and known_failure_engine is not None:
        known_failure_audit = audit_matrix(
            matrix,
            known_failure_engine,
            known_failure_rules,
            categories=known_failure_categories,
            allow_missing_known_failures=args.allow_missing_known_failures,
        )
        audit_name = f"known-failure-audit-{known_failure_engine}.json"
        (output_dir / audit_name).write_text(
            json.dumps(known_failure_audit, indent=2, sort_keys=True),
            encoding="utf-8",
        )
        summary["known_failure_audits"] = {
            known_failure_engine: {
                "manifest": str(args.known_failures),
                "output": audit_name,
                "ok": known_failure_audit["ok"],
                "allow_missing_known_failures": args.allow_missing_known_failures,
                "categories": known_failure_audit["categories"],
                "counts": known_failure_audit["counts"],
                "category_counts": known_failure_audit["category_counts"],
            }
        }

    (output_dir / "matrix.json").write_text(
        json.dumps(matrix, indent=2, sort_keys=True), encoding="utf-8"
    )
    (output_dir / "summary.json").write_text(
        json.dumps(summary, indent=2, sort_keys=True), encoding="utf-8"
    )

    try:
        from .render_html import render_html
        html_path = render_html(output_dir)
        print(f"[wpt-cross] wrote html report: {html_path}")
    except Exception as exc:
        print(f"[wpt-cross] html render failed: {exc}", file=sys.stderr)

    # Compact text summary on stdout.
    print(f"\n=== WPT cross-engine summary ({len(cases)} cases) ===")
    for engine in args.engine:
        counts = summary["engines"][engine]
        ordered = ", ".join(f"{k}={v}" for k, v in sorted(counts.items()))
        print(f"  {engine}: {ordered}")
    if known_failure_audit is not None and known_failure_engine is not None:
        counts = known_failure_audit["counts"]
        print(
            f"  {known_failure_engine} known-failure audit: "
            "known={known_failures}, resolved={resolved_known_failures}, "
            "mismatched={mismatched_known_failures}, "
            "missing={missing_expected_failures}, "
            "skipped={skipped_known_failures}, "
            "unexpected={unexpected_failures}".format(**counts)
        )
    print(f"output: {output_dir}")
    if incomplete:
        return 6
    if known_failure_audit is not None and not known_failure_audit["ok"]:
        print(
            "[wpt-cross] known-failure audit found unexpected, changed, missing, or resolved failures",
            file=sys.stderr,
        )
        return 5
    return 0


if __name__ == "__main__":
    sys.exit(main())
