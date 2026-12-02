from __future__ import annotations

from wpt_cross_test_support import *


class WptCrossCaseListsTests(WptCrossTestCase):
    def test_repo_case_lists_are_overwritten_for_primary_engine(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            out_dir = Path(temp_dir)
            matrix = [
                {
                    "case_path": "c/timeout.html",
                    "results": {
                        "chrome": {"status": "pass"},
                        "moli": {"status": "timeout"},
                    },
                },
                {
                    "case_path": "b/fail.html",
                    "results": {
                        "chrome": {"status": "pass"},
                        "moli": {"status": "fail"},
                    },
                },
                {
                    "case_path": "a/pass.html",
                    "results": {
                        "chrome": {"status": "fail"},
                        "moli": {"status": "pass"},
                    },
                },
                {
                    "case_path": "d/crash.html",
                    "results": {
                        "chrome": {"status": "pass"},
                        "moli": {"status": "crash"},
                    },
                },
                {
                    "case_path": "f/error.html",
                    "results": {
                        "chrome": {"status": "pass"},
                        "moli": {"status": "error"},
                    },
                },
                {
                    "case_path": "e/stalled.html",
                    "results": {
                        "chrome": {"status": "pass"},
                        "moli": {"status": "harness-stalled"},
                    },
                },
                {
                    "case_path": "g/missing.html",
                    "results": {
                        "chrome": {"status": "pass"},
                    },
                },
                {
                    "case_path": "h/unknown.html",
                    "results": {
                        "chrome": {"status": "pass"},
                        "moli": {"status": "unknown"},
                    },
                },
            ]

            _write_repo_case_lists(
                matrix,
                ["chrome", "moli"],
                case_list_dir=out_dir,
            )

            expected = {
                "passed-cases.txt": "a/pass.html\n",
                "failed-cases.txt": "b/fail.html\n",
                "timeout-cases.txt": "c/timeout.html\n",
                "crash-cases.txt": "d/crash.html\n",
                "harness-stalled-cases.txt": "e/stalled.html\n",
                "error-cases.txt": "f/error.html\n",
                "missing-cases.txt": "g/missing.html\n",
                "other-cases.txt": "h/unknown.html\n",
            }
            for file_name, content in expected.items():
                self.assertEqual((out_dir / file_name).read_text(encoding="utf-8"), content)

            _write_repo_case_lists(
                [
                    {
                        "case_path": "only/pass.html",
                        "results": {"moli": {"status": "pass"}},
                    }
                ],
                ["moli"],
                case_list_dir=out_dir,
            )

            self.assertEqual(
                (out_dir / "passed-cases.txt").read_text(encoding="utf-8"),
                "only/pass.html\n",
            )
            for file_name in CASE_LIST_FILES.values():
                expected_content = "only/pass.html\n" if file_name == "passed-cases.txt" else ""
                self.assertEqual(
                    (out_dir / file_name).read_text(encoding="utf-8"),
                    expected_content,
                )
    def test_repo_case_lists_only_refresh_for_full_runs(self) -> None:
        parser = _build_parser()
        full = parser.parse_args(
            [
                "--wpt-root",
                "/tmp/wpt",
                "--engine",
                "moli",
                "--output-dir",
                "/tmp/out",
            ]
        )
        explicit_case = parser.parse_args(
            [
                "--wpt-root",
                "/tmp/wpt",
                "--engine",
                "moli",
                "--output-dir",
                "/tmp/out",
                "--case",
                "custom-elements/Document-createElement.html",
            ]
        )
        dir_prefix = parser.parse_args(
            [
                "--wpt-root",
                "/tmp/wpt",
                "--engine",
                "moli",
                "--output-dir",
                "/tmp/out",
                "--dir-prefix",
                "shadow-dom",
            ]
        )
        limited = parser.parse_args(
            [
                "--wpt-root",
                "/tmp/wpt",
                "--engine",
                "moli",
                "--output-dir",
                "/tmp/out",
                "--limit",
                "1",
            ]
        )
        tentative = parser.parse_args(
            [
                "--wpt-root",
                "/tmp/wpt",
                "--engine",
                "moli",
                "--output-dir",
                "/tmp/out",
                "--include-tentative",
            ]
        )
        any_js = parser.parse_args(
            [
                "--wpt-root",
                "/tmp/wpt",
                "--engine",
                "moli",
                "--output-dir",
                "/tmp/out",
                "--any-js-global",
                "window",
            ]
        )
        layout = parser.parse_args(
            [
                "--wpt-root",
                "/tmp/wpt",
                "--engine",
                "moli",
                "--output-dir",
                "/tmp/out",
                "--profile",
                "layout",
            ]
        )
        all_profiles = parser.parse_args(
            [
                "--wpt-root",
                "/tmp/wpt",
                "--engine",
                "moli",
                "--output-dir",
                "/tmp/out",
                "--profile",
                "all",
            ]
        )

        self.assertTrue(_is_full_case_list_run(full))
        self.assertTrue(_is_full_case_list_run(all_profiles))
        self.assertFalse(_is_full_case_list_run(layout))
        self.assertFalse(_is_full_case_list_run(explicit_case))
        self.assertFalse(_is_full_case_list_run(dir_prefix))
        self.assertFalse(_is_full_case_list_run(limited))
        self.assertFalse(_is_full_case_list_run(tentative))
        self.assertFalse(_is_full_case_list_run(any_js))
    def test_main_does_not_refresh_repo_case_lists_for_non_full_runs(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            manifest = root / "known.json"
            output_dir = root / "out"
            repo_case_lists = root / "repo-case-lists"
            repo_case_lists.mkdir()
            (repo_case_lists / "passed-cases.txt").write_text(
                "existing/full-case.html\n",
                encoding="utf-8",
            )
            manifest.write_text(
                json.dumps({"engine": "moli", "rules": []}),
                encoding="utf-8",
            )

            code = self._run_wpt_cross_with_fake_moli(
                output_dir=output_dir,
                known_failures=manifest,
                case_status="pass",
                extra_args=["--limit", "1"],
            )

            self.assertEqual(code, 0)
            self.assertEqual(
                (repo_case_lists / "passed-cases.txt").read_text(encoding="utf-8"),
                "existing/full-case.html\n",
            )
            self.assertFalse((repo_case_lists / "failed-cases.txt").exists())
