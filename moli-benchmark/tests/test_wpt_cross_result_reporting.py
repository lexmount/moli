from __future__ import annotations

from wpt_cross_test_support import *


class WptCrossResultReportingTests(WptCrossTestCase):
    def test_case_result_dict_records_payload_source(self) -> None:
        row = case_result_to_dict(
            CaseResult(
                case_path="example.html",
                url="http://example.test/example.html",
                status="pass",
                duration_ms=1.0,
                payload_source="completion-callback",
            )
        )

        self.assertEqual(row["payload_source"], "completion-callback")
    def test_case_result_dict_records_reftest_comparisons_and_artifacts(self) -> None:
        row = case_result_to_dict(
            CaseResult(
                case_path="css/example.html",
                url="http://example.test/css/example.html",
                status="fail",
                duration_ms=1.0,
                test_type="reftest",
                reftest_comparisons=[
                    {
                        "reference_path": "css/example-ref.html",
                        "relation": "==",
                        "passed": False,
                        "max_difference": 255,
                        "different_pixels": 10,
                    }
                ],
                artifacts={
                    "test": "artifacts/moli/example/test.png",
                    "references": [
                        {
                            "reference": "artifacts/moli/example/reference-01.png",
                            "diff": "artifacts/moli/example/diff-01.png",
                        }
                    ],
                },
            )
        )

        self.assertEqual(row["test_type"], "reftest")
        self.assertEqual(row["reftest_comparisons"][0]["relation"], "==")
        self.assertEqual(row["artifacts"]["test"], "artifacts/moli/example/test.png")
    def test_case_result_dict_records_failure_details(self) -> None:
        row = case_result_to_dict(
            CaseResult(
                case_path="example.html",
                url="http://example.test/example.html",
                status="fail",
                duration_ms=1.0,
                failures=[
                    {
                        "name": "subtest name",
                        "status": 1,
                        "status_name": "FAIL",
                        "message": "expected true got false",
                    }
                ],
            )
        )

        self.assertEqual(
            row["failures"],
            [
                {
                    "name": "subtest name",
                    "status": 1,
                    "status_name": "FAIL",
                    "message": "expected true got false",
                }
            ],
        )
