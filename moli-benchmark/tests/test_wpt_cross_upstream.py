from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from pathlib import Path
from textwrap import dedent
from unittest.mock import patch

from moli_benchmark.wpt_cross.__main__ import main
from moli_benchmark.wpt_cross.case_set import WptCase
from moli_benchmark.wpt_cross.results import CaseResult, EngineRunResult, LAYOUT_VIEWPORT
from moli_benchmark.wpt_cross.upstream import (
    UpstreamCase,
    _result_from_report,
    runner_python,
    upstream_cases,
)
from moli_benchmark.wpt_cross.wptrunner_worker import _configure_test_fonts


class UpstreamRunnerTests(unittest.TestCase):
    @unittest.skipUnless(os.environ.get("WPT_ROOT"), "requires a WPT checkout with wptrunner")
    def test_webdriver_restart_discards_the_previous_profile(self):
        # Load the real browser adapter in the checkout's Python environment.
        root = Path(os.environ["WPT_ROOT"]).resolve()
        product_dir = Path(__file__).resolve().parents[1] / "moli_benchmark/wpt_cross"
        script = dedent("""
            import logging
            import sys
            from pathlib import Path
            from unittest.mock import patch
            from tools import localpaths

            sys.path.insert(0, sys.argv[1])
            from wptrunner.browsers.base import WebDriverBrowser
            from wptrunner_product import MoliBrowser

            def profile(browser):
                command = browser.make_command()
                return Path(command[command.index("--profile-dir") + 1])

            browser = MoliBrowser(logging.getLogger(), manager_number=0, webdriver_binary="moli")
            first = profile(browser)
            marker = first / "registration"
            marker.touch()
            with patch.object(WebDriverBrowser, "stop", return_value=False):
                stopped = browser.stop()
                assert not stopped
                assert profile(browser) == first and marker.exists()
            stopped = browser.stop(force=True)
            assert stopped
            assert not first.exists()
            second = profile(browser)
            assert second != first and second.is_dir() and not any(second.iterdir())
            browser.cleanup()
            assert not second.exists()
        """)
        subprocess.run(
            [runner_python(root), "-c", script, product_dir], cwd=root, check=True, timeout=30,
        )

    @unittest.skipUnless(sys.platform == "linux" and shutil.which("fc-list"), "requires Fontconfig")
    def test_worker_adds_only_ahem_to_the_inherited_font_config(self):
        fixture = Path(__file__).resolve().parents[2] / "moli-layout/tests/fixtures/moli-ahem.ttf"
        with tempfile.TemporaryDirectory(prefix="wpt & fonts-") as directory, patch.dict(os.environ):
            root = Path(directory)
            inherited = root / "host.conf"
            host_fonts = root / "host-fonts"
            host_fonts.mkdir()
            shutil.copyfile(fixture, host_fonts / "existing.ttf")
            host_config = '<fontconfig><dir prefix="relative">host-fonts</dir></fontconfig>'
            inherited.write_text(host_config, encoding="utf-8")
            os.environ["FONTCONFIG_FILE"] = str(inherited)
            with _configure_test_fonts(root, root):
                self.assertEqual(os.environ["FONTCONFIG_FILE"], str(inherited))

            fonts = root / "fonts"
            fonts.mkdir()
            shutil.copyfile(fixture, fonts / "Ahem.ttf")
            shutil.copyfile(fixture, fonts / "unused.ttf")
            os.environ["FONTCONFIG_PATH"] = str(root)
            for filename in [str(inherited), inherited.name]:
                os.environ["FONTCONFIG_FILE"] = filename
                with tempfile.TemporaryDirectory(dir=root) as worker:
                    with _configure_test_fonts(root, Path(worker)):
                        paths = subprocess.check_output(
                            ["fc-list", "-f", "%{file}\n"], text=True
                        ).splitlines()
                        self.assertCountEqual(
                            list(map(Path, paths)),
                            [host_fonts / "existing.ttf", Path(worker) / "fonts/Ahem.ttf"],
                        )
                    self.assertEqual(os.environ["FONTCONFIG_FILE"], filename)
            del os.environ["FONTCONFIG_FILE"]
            with tempfile.TemporaryDirectory(dir=root) as worker:
                with self.assertRaisesRegex(RuntimeError, "runner failed"):
                    with _configure_test_fonts(root, Path(worker)):
                        raise RuntimeError("runner failed")
                self.assertNotIn("FONTCONFIG_FILE", os.environ)
            self.assertFalse(Path(worker).exists())
            self.assertEqual(inherited.read_text(encoding="utf-8"), host_config)

    def test_manifest_lookup_preserves_legacy_case_ids_and_authored_query(self):
        cases = [
            WptCase("dom/variant.any.js?flag=&moli-wpt-any=dedicatedworker"),
            WptCase("dom/example.html"),
            WptCase("dom/unlisted.html"),
        ]
        manifest = {"items": {"testharness": {"dom": {
            "variant.any.js": ["hash", ["dom/variant.any.worker.html?flag", {}]],
            "example.html": ["hash", [None, {}]],
        }}}}
        with tempfile.TemporaryDirectory() as temp_dir:
            wpt_root = Path(temp_dir)
            (wpt_root / "MANIFEST.json").write_text(json.dumps(manifest), encoding="utf-8")
            tests = upstream_cases(wpt_root, cases)

        self.assertEqual(tests, {
            cases[0].case_path: UpstreamCase("/dom/variant.any.worker.html?flag", "testharness"),
            cases[1].case_path: UpstreamCase("/dom/example.html", "testharness"),
        })

    def test_expected_subtest_failure_is_a_failure_in_the_cross_engine_matrix(self):
        case = WptCase("dom/example.html")
        test = UpstreamCase("/dom/example.html", "testharness")
        entry = {
            "status": "OK",
            "duration": 3,
            "subtests": [{"name": "an assertion", "status": "FAIL", "message": "value differs"}],
        }
        result = _result_from_report(case, test, entry)
        self.assertEqual((result.status, result.harness_status, result.subtests_fail), ("fail", 0, 1))
        self.assertEqual(result.failure_names, ["an assertion"])

    def test_only_complete_wptrunner_results_refresh_the_moli_case_lists(self):
        case = WptCase("dom/example.html")
        test = UpstreamCase("/dom/example.html", "testharness")
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            lists = root / "lists"
            lists.mkdir()
            baseline = lists / "passed-cases.txt"
            baseline.write_text("previous.html\n", encoding="utf-8")
            run_lists = root / "out" / "case-lists"
            argv = [
                "--wpt-root", str(root), "--engine", "moli",
                "--profile", "all", "--parallelism", "7", "--output-dir", str(root / "out"),
            ]
            result = EngineRunResult("moli", None, None, None, "wptrunner:moli", None)
            with (
                patch("moli_benchmark.wpt_cross.__main__._select_cases", return_value=[case]),
                patch("moli_benchmark.wpt_cross.__main__.upstream_cases", return_value={case.case_path: test}),
                patch("moli_benchmark.wpt_cross.__main__.REPO_CASE_LIST_DIR", lists),
                patch("moli_benchmark.wpt_cross.__main__.run_upstream_on_cases", return_value=result) as run,
                redirect_stdout(StringIO()),
                redirect_stderr(StringIO()),
            ):
                result.setup_error = "missing result"
                self.assertEqual(main(argv), 6)
                self.assertFalse(run_lists.exists())
                self.assertEqual(baseline.read_text(encoding="utf-8"), "previous.html\n")
                result.setup_error = None
                result.cases = [CaseResult(case.case_path, test.test_id, "fail", 1)]
                self.assertEqual(main(argv), 0)
                self.assertEqual(run.call_args.kwargs["viewport"], LAYOUT_VIEWPORT)
                self.assertEqual(run.call_args.kwargs["parallelism"], 7)
                self.assertEqual(run.call_args.kwargs["scheduled_cases"], [case])
                self.assertEqual((run_lists / "failed-cases.txt").read_text(encoding="utf-8"), "dom/example.html\n")
                self.assertEqual((lists / "failed-cases.txt").read_text(encoding="utf-8"), "dom/example.html\n")
                self.assertEqual(baseline.read_text(encoding="utf-8"), "")
