from __future__ import annotations

from wpt_cross_test_support import *


class WptCrossRunnerOrchestrationTests(WptCrossTestCase):
    def test_parser_rejects_removed_timeout_flags_and_legacy_parallelism(self) -> None:
        parser = _build_parser()
        base = [
            "--wpt-root",
            "/tmp/wpt",
            "--engine",
            "chrome",
            "--output-dir",
            "/tmp/out",
        ]
        for removed_flag in (
            "--case-timeout",
            "--case-timeout-engine",
            "--cdp-parallelism",
        ):
            with self.subTest(removed_flag=removed_flag), self.assertRaises(SystemExit):
                parser.parse_args([*base, removed_flag, "1"])

        for invalid_parallelism in ("0", "-1", "not-an-integer"):
            with self.subTest(invalid_parallelism=invalid_parallelism), self.assertRaises(
                SystemExit
            ):
                parser.parse_args(
                    [*base, "--parallelism", invalid_parallelism]
                )
    def test_main_matrix_preserves_harness_message(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            manifest = root / "known.json"
            output_dir = root / "out"
            manifest.write_text(
                json.dumps(
                    {
                        "engine": "moli",
                        "rules": [
                            {
                                "case_path": "known.html",
                                "expected_status": "fail",
                                "message_contains": "tracked message",
                            }
                        ],
                    }
                ),
                encoding="utf-8",
            )

            code = self._run_wpt_cross_with_fake_moli(
                output_dir=output_dir,
                known_failures=manifest,
                case_status="fail",
                failure_message="expected 555 but got 100",
            )

            self.assertEqual(code, 0)
            matrix = json.loads((output_dir / "matrix.json").read_text(encoding="utf-8"))
            result = matrix[0]["results"]["moli"]
            self.assertEqual(
                result["harness_message"],
                "Harness completed with a tracked message",
            )
            audit = json.loads(
                (output_dir / "known-failure-audit-moli.json").read_text(
                    encoding="utf-8"
                )
            )
            self.assertEqual(
                audit["known_failures"][0]["harness_message"],
                "Harness completed with a tracked message",
            )
    def test_build_partial_preserves_diagnostic_fields(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            output_dir = Path(temp_dir)
            (output_dir / "engine-moli.json").write_text(
                json.dumps(
                    {
                        "cases": [
                            {
                                "case_path": "known.html",
                                "status": "fail",
                                "duration_ms": 1.0,
                                "subtests": {
                                    "total": 0,
                                    "pass": 0,
                                    "fail": 0,
                                    "timeout": 0,
                                    "notrun": 0,
                                },
                                "harness_status_name": "ERROR",
                                "harness_message": "Unhandled rejection: cycle",
                                "error": "testharness completed without reporting any subtests",
                                "test_type": "reftest",
                                "failures": [{"name": "== known-ref.html"}],
                                "failure_names": ["== known-ref.html"],
                                "reftest_comparisons": [
                                    {
                                        "reference_path": "known-ref.html",
                                        "relation": "==",
                                        "passed": False,
                                        "max_difference": 255,
                                        "different_pixels": 10,
                                    }
                                ],
                                "artifacts": {
                                    "test": "artifacts/moli/known/test.png",
                                    "references": [
                                        {
                                            "reference": "artifacts/moli/known/reference-01.png",
                                            "diff": "artifacts/moli/known/diff-01.png",
                                        }
                                    ],
                                },
                            }
                        ]
                    }
                ),
                encoding="utf-8",
            )

            with redirect_stdout(StringIO()):
                code = build_partial_main([str(output_dir), "--engine", "moli"])

            self.assertEqual(code, 0)
            matrix = json.loads(
                (output_dir / "matrix.partial.moli.json").read_text(
                    encoding="utf-8"
                )
            )
            self.assertEqual(
                matrix[0]["results"]["moli"]["harness_message"],
                "Unhandled rejection: cycle",
            )
            self.assertEqual(matrix[0]["test_type"], "reftest")
            result = matrix[0]["results"]["moli"]
            self.assertEqual(result["failure_names"], ["== known-ref.html"])
            self.assertEqual(result["reftest_comparisons"][0]["relation"], "==")
            self.assertEqual(
                result["artifacts"]["test"],
                "artifacts/moli/known/test.png",
            )
    def test_parser_accepts_known_failure_audit_options(self) -> None:
        parser = _build_parser()
        args = parser.parse_args(
            [
                "--wpt-root",
                "/tmp/wpt",
                "--engine",
                "moli",
                "--output-dir",
                "/tmp/out",
                "--known-failures",
                "/tmp/known.json",
                "--known-failures-engine",
                "moli",
                "--allow-missing-known-failures",
            ]
        )

        self.assertEqual(args.known_failures, Path("/tmp/known.json"))
        self.assertEqual(args.known_failures_engine, "moli")
        self.assertTrue(args.allow_missing_known_failures)
    def test_main_writes_known_failure_audit_when_manifest_matches(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            docs = root / "docs"
            wpt = root / "wpt"
            docs.mkdir()
            wpt.mkdir()
            (docs / "wasm-current.md").write_text("# wasm\n", encoding="utf-8")
            (wpt / "known.html").write_text("<!doctype html>", encoding="utf-8")
            manifest = root / "known.json"
            output_dir = root / "out"
            manifest.write_text(
                json.dumps(
                    {
                        "engine": "moli",
                        "categories": {
                            "wasm": {
                                "tracking_doc": "docs/wasm-current.md",
                                "scope": "tracked wasm failure",
                                "evidence": [
                                    {
                                        "kind": "doc",
                                        "path": "docs/wasm-current.md",
                                        "note": "local fixture evidence",
                                    },
                                    {
                                        "kind": "wpt",
                                        "path": "wpt/known.html",
                                        "note": "known failure source fixture",
                                    }
                                ],
                            }
                        },
                        "rules": [
                            {
                                "case_path": "known.html",
                                "category": "wasm",
                                "expected_status": "fail",
                                "message_contains": "expected 555",
                                "reason": "tracked wasm failure",
                            }
                        ],
                    }
                ),
                encoding="utf-8",
            )

            code = self._run_wpt_cross_with_fake_moli(
                output_dir=output_dir,
                known_failures=manifest,
                case_status="fail",
            )

            self.assertEqual(code, 0)
            audit = json.loads(
                (output_dir / "known-failure-audit-moli.json").read_text(
                    encoding="utf-8"
                )
            )
            self.assertTrue(audit["ok"])
            self.assertEqual(audit["counts"]["known_failures"], 1)
            self.assertEqual(audit["categories"]["wasm"]["scope"], "tracked wasm failure")
            summary = json.loads((output_dir / "summary.json").read_text(encoding="utf-8"))
            self.assertTrue(summary["known_failure_audits"]["moli"]["ok"])
            self.assertEqual(
                summary["known_failure_audits"]["moli"]["categories"]["wasm"][
                    "tracking_doc"
                ],
                "docs/wasm-current.md",
            )
            self.assertEqual(
                summary["known_failure_audits"]["moli"]["category_counts"][
                    "known_failures"
                ],
                {"wasm": 1},
            )
    def test_main_can_skip_missing_known_failures_for_focused_runs(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            manifest = root / "known.json"
            output_dir = root / "out"
            manifest.write_text(
                json.dumps(
                    {
                        "engine": "moli",
                        "rules": [
                            {
                                "case_path": "known.html",
                                "expected_status": "fail",
                                "message_contains": "expected 555",
                            },
                            {
                                "case_path": "not-run.html",
                                "expected_status": "fail",
                            },
                        ],
                    }
                ),
                encoding="utf-8",
            )

            code = self._run_wpt_cross_with_fake_moli(
                output_dir=output_dir,
                known_failures=manifest,
                case_status="fail",
                allow_missing_known_failures=True,
            )

            self.assertEqual(code, 0)
            audit = json.loads(
                (output_dir / "known-failure-audit-moli.json").read_text(
                    encoding="utf-8"
                )
            )
            self.assertTrue(audit["ok"])
            self.assertEqual(audit["counts"]["known_failures"], 1)
            self.assertEqual(audit["counts"]["missing_expected_failures"], 0)
            self.assertEqual(audit["counts"]["skipped_known_failures"], 1)
            summary = json.loads((output_dir / "summary.json").read_text(encoding="utf-8"))
            self.assertEqual(
                summary["known_failure_audits"]["moli"]["counts"][
                    "skipped_known_failures"
                ],
                1,
            )
    def test_main_returns_nonzero_when_known_failure_audit_finds_unexpected_failure(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            manifest = root / "known.json"
            output_dir = root / "out"
            manifest.write_text(
                json.dumps({"engine": "moli", "rules": []}), encoding="utf-8"
            )

            code = self._run_wpt_cross_with_fake_moli(
                output_dir=output_dir,
                known_failures=manifest,
                case_status="fail",
            )

            self.assertEqual(code, 5)
            audit = json.loads(
                (output_dir / "known-failure-audit-moli.json").read_text(
                    encoding="utf-8"
                )
            )
            self.assertFalse(audit["ok"])
            self.assertEqual(audit["counts"]["unexpected_failures"], 1)
    def test_main_returns_nonzero_when_known_failure_is_resolved(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            manifest = root / "known.json"
            output_dir = root / "out"
            manifest.write_text(
                json.dumps(
                    {
                        "engine": "moli",
                        "rules": [
                            {
                                "case_path": "known.html",
                                "expected_status": "fail",
                            }
                        ],
                    }
                ),
                encoding="utf-8",
            )

            code = self._run_wpt_cross_with_fake_moli(
                output_dir=output_dir,
                known_failures=manifest,
                case_status="pass",
            )

            self.assertEqual(code, 5)
            audit = json.loads(
                (output_dir / "known-failure-audit-moli.json").read_text(
                    encoding="utf-8"
                )
            )
            self.assertFalse(audit["ok"])
            self.assertEqual(audit["counts"]["resolved_known_failures"], 1)
