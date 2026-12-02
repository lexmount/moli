from __future__ import annotations

import tempfile
import unittest
from pathlib import Path

from moli_benchmark.wpt_cross.case_set import enumerate_cases, explicit_case


class CrashtestTests(unittest.TestCase):
    def test_name_rules_distinguish_markup_from_script_harnesses(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            expected = {
                "dom/example-crash.html": "crashtest",
                "dom/example-crash.sub.html": "crashtest",
                "dom/crashtests/example.htm": "crashtest",
                "dom/crashtests/example.svg": "crashtest",
                "dom/crashtests/example.xhtml": "crashtest",
                "dom/crashtests/example.any.js": "testharness",
                "dom/crashtests/example.window.js": "testharness",
                "dom/crash.html": "testharness",
                "dom/example-crash-other.html": "testharness",
                "dom/example.html?mode=-crash": "testharness",
            }
            for name, test_type in expected.items():
                path = root / name.split("?", 1)[0]
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("<!doctype html>")
                with self.subTest(name=name):
                    self.assertEqual(explicit_case(root, name).test_type, test_type)

    def test_discovery_applies_support_filters_and_crashtest_precedence(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            for name, source in {
                "dom/example-crash.html": '<meta name="variant" content="?ignored">',
                "dom/crashtests/also-harness.html": '<script src="/resources/testharness.js"></script>',
                "dom/ordinary.html": "<!doctype html>",
                "dom/resources/support-crash.html": "<!doctype html>",
                "css/css-flexbox/layout-crash.html": "<!doctype html>",
            }.items():
                path = root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(source)
            cases = enumerate_cases(root)
            self.assertEqual([(case.case_path, case.test_type) for case in cases], [
                ("dom/crashtests/also-harness.html", "crashtest"),
                ("dom/example-crash.html", "crashtest"),
            ])


if __name__ == "__main__":
    unittest.main()
