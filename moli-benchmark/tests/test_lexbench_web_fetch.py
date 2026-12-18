from __future__ import annotations

import argparse
import contextlib
import copy
import hashlib
import io
import json
from pathlib import Path
import shlex
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from moli_benchmark import lexbench_web_fetch as profile


def encoded(value):
    return (json.dumps(value, ensure_ascii=False, indent=2) + "\n").encode()


def population():
    cases = []
    for family, count in profile.COUNTS.items():
        for index in range(count):
            cases.append({
                "id": f"{family}-{index}",
                "track": "image" if family in {"media_file", "web_media"} else family,
                "task_kind": "file" if family == "media_file" else "body",
                "source_benchmark": {"input_media_kind": "html_page"},
                "reference": {"text": "unchanged reference"},
                "acceptance": {"threshold": 0.9},
            })
    return {"content_scope": "full", "scoring_scope": "full",
            "comparison": {"requested_score_scope": "full"}, "cases": cases}


class LexBenchProfileTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name).resolve()
        self.dataset = population()
        self.source = self.root / "dataset.json"
        self.source.write_bytes(encoded(self.dataset))
        self.binary = self.root / "moli"
        self.binary.write_bytes(b"test binary")
        self.library = self.root / "native_dns.dylib"
        self.library.write_bytes(b"test library")
        self.args = argparse.Namespace(dataset=self.source, moli_bin=self.binary,
                                       native_dns_library=self.library,
                                       output_dir=self.root / "new-output", prepare_only=False, category_config=None)
        main = copy.deepcopy(self.dataset)
        main["content_scope"] = main["scoring_scope"] = "main"
        main["comparison"]["requested_score_scope"] = "main"
        self.addCleanup(patch.stopall)
        for name, value in (("RAW_DATASET_SHA256", profile.digest(self.source)),
                            ("MAIN_DATASET_SHA256", hashlib.sha256(encoded(main)).hexdigest())):
            patch.object(profile, name, value).start()
        self.version = patch.object(profile.subprocess, "check_output", return_value="moli 1.1.31\n").start()
        self.adapter = patch.object(profile, "validate_adapter", return_value={"validated_native_commands": 532}).start()
        self.collect = patch.object(profile.subprocess, "run").start()
        patch.object(profile.platform, "platform", return_value="test-platform").start()

    def run_profile(self):
        with contextlib.redirect_stdout(io.StringIO()):
            return profile.run(self.args)

    def test_commands_match_source_experiment(self):
        source = Path(__file__).resolve().parents[1] / "profiles/lexbench-web-fetch-v5/parameters-by-category.txt"
        expected = {}
        category = None
        for line in source.read_text().splitlines():
            if ": " in line and line.partition(": ")[0] in profile.COUNTS:
                category = line.partition(": ")[0]
            if line.startswith("moli fetch "):
                expected[category] = shlex.split(line)[1:-1]
        self.assertEqual(profile.NATIVE_ARGUMENTS, expected)

    def test_preparation_changes_only_scope_and_declared_media_metadata(self):
        dataset = profile.prepare_dataset(self.source)
        self.assertEqual(dataset["cases"], self.dataset["cases"])
        self.assertEqual(dataset["content_scope"], "main")
        self.assertEqual(dataset["scoring_scope"], "main")
        self.assertEqual(dataset["comparison"]["requested_score_scope"], "main")
        self.assertEqual(json.loads(self.source.read_text()), self.dataset)

    def test_modified_input_is_rejected_before_any_execution(self):
        self.source.write_bytes(self.source.read_bytes() + b" ")
        with self.assertRaisesRegex(ValueError, "hash differs"):
            self.run_profile()
        self.version.assert_not_called()
        self.collect.assert_not_called()
        self.assertFalse(self.args.output_dir.exists())

    def test_only_the_two_known_missing_html_declarations_are_filled(self):
        self.dataset["cases"][0]["id"] = next(iter(profile.HTML_DECLARATIONS))
        self.dataset["cases"][0]["source_benchmark"] = {}
        self.source.write_bytes(encoded(self.dataset))
        with patch.object(profile, "RAW_DATASET_SHA256", profile.digest(self.source)):
            prepared = profile.prepare_dataset(self.source)
        self.assertEqual(prepared["cases"][0]["source_benchmark"], {"input_media_kind": "html_page"})
        self.assertEqual(prepared["cases"][0]["reference"], self.dataset["cases"][0]["reference"])
        self.dataset["cases"][0]["id"] = "unknown"
        self.source.write_bytes(encoded(self.dataset))
        with patch.object(profile, "RAW_DATASET_SHA256", profile.digest(self.source)):
            with self.assertRaisesRegex(ValueError, "media kind"):
                profile.prepare_dataset(self.source)

    def test_all_tasks_are_partitioned_once_and_budgets_are_fixed(self):
        self.assertEqual(self.run_profile(), 0)
        plan = json.loads((self.args.output_dir / "plan.json").read_text())
        self.assertEqual(plan["content_scope"], "main")
        prepared = json.loads((self.args.output_dir / "dataset.json").read_text())
        self.assertEqual(prepared["content_scope"], "main")
        self.assertEqual(prepared["scoring_scope"], "main")
        commands = plan["commands"]
        self.assertEqual(len(commands), 8)
        selected = []
        for category, command in zip(profile.COUNTS, commands):
            self.assertEqual(command[:3], [profile.sys.executable, "-m", "harness.cli"])
            for flag, expected in (("--timeout", "45"), ("--max-failure-retries", "1"),
                                   ("--workers", "4"), ("--retrieval-mode", "native")):
                self.assertEqual(command[command.index(flag) + 1], expected)
            ids = command[command.index("--case-ids") + 1].split(",")
            self.assertEqual(len(ids), profile.COUNTS[category])
            selected.extend(ids)
            config = json.loads((self.args.output_dir / (category + ".json")).read_text())
            provider = config["providers"]["moli-webfetch"]
            extras = provider.get("native_extra_arguments")
            if extras is None:
                variants = list(provider["native_extra_arguments_by_media_kind"].values())
                self.assertTrue(all(value == variants[0] for value in variants))
                extras = variants[0]
            self.assertEqual(extras[extras.index("--timeout-ms") + 1], "45000")
            self.assertNotIn("--http-timeout", extras)
            self.assertNotIn("--http-connect-timeout", extras)
        self.assertEqual(len(selected), len(set(selected)))
        self.assertEqual(set(selected), {case["id"] for case in self.dataset["cases"]})
        self.assertEqual(self.collect.call_count, 8)
        self.assertTrue(all(call.kwargs == {"check": True} for call in self.collect.call_args_list))
        self.version.assert_called_once_with([str(self.binary), "--version"], text=True, timeout=45)

    def test_prepare_only_validates_but_never_collects(self):
        self.args.prepare_only = True
        self.run_profile()
        self.adapter.assert_called_once()
        self.collect.assert_not_called()
        self.assertTrue((self.args.output_dir / "plan.json").exists())

    def test_existing_output_is_preserved(self):
        self.args.output_dir.mkdir()
        marker = self.args.output_dir / "original.txt"
        marker.write_text("keep")
        with self.assertRaises(FileExistsError):
            self.run_profile()
        self.assertEqual(marker.read_text(), "keep")
        self.assertEqual(list(self.args.output_dir.iterdir()), [marker])
        self.collect.assert_not_called()

    def test_incomplete_and_duplicate_populations_are_rejected(self):
        for cases in (self.dataset["cases"][:-1], self.dataset["cases"][:-1] + [self.dataset["cases"][0]]):
            dataset = {**self.dataset, "cases": cases}
            with patch.object(profile, "prepare_dataset", return_value=dataset):
                with self.assertRaisesRegex(ValueError, "532-task population"):
                    self.run_profile()
        self.collect.assert_not_called()

    def test_incompatible_adapter_stops_before_collection(self):
        self.adapter.side_effect = ValueError("unsupported native arguments")
        with self.assertRaisesRegex(ValueError, "unsupported"):
            self.run_profile()
        self.collect.assert_not_called()

    def test_failed_cohort_has_no_wrapper_retry(self):
        self.collect.side_effect = subprocess.CalledProcessError(1, "webstone")
        with self.assertRaises(subprocess.CalledProcessError):
            self.run_profile()
        self.assertEqual(self.collect.call_count, 1)

    def test_family_uses_declared_type_not_url(self):
        self.assertEqual(profile.family({"track": "video", "task_kind": "file"}), "media_file")
        self.assertEqual(profile.family({"track": "video", "task_kind": "resource"}), "web_media")
        self.assertEqual(profile.family({"track": "web", "url": "https://dynamic.example"}), "web")

    def test_category_override_applies_only_to_the_selected_family(self):
        argv = list(profile.NATIVE_ARGUMENTS["articles"])
        argv[argv.index("--delay-ms") + 1] = "2500"
        config = self.root / "custom.json"
        config.write_text(json.dumps({"articles": argv}))
        self.args.category_config = config
        self.run_profile()
        effective = json.loads((self.args.output_dir / "category-arguments.json").read_text())
        self.assertEqual(effective["articles"], argv)
        for category in set(profile.COUNTS) - {"articles"}:
            self.assertEqual(effective[category], profile.NATIVE_ARGUMENTS[category])
        plan = json.loads((self.args.output_dir / "plan.json").read_text())
        self.assertEqual(plan["parameter_profile"], "custom")
        native = json.loads((self.args.output_dir / "articles.json").read_text())["providers"]["moli-webfetch"]
        extra = native["native_extra_arguments"]
        self.assertEqual(extra[extra.index("--delay-ms") + 1], "2500")
        self.assertEqual(self.adapter.call_args.args[2], effective)

    def test_invalid_overrides_never_reach_binary_or_collection(self):
        original = profile.NATIVE_ARGUMENTS["articles"]
        wrong_timeout = list(original)
        wrong_timeout[wrong_timeout.index("--timeout-ms") + 1] = "90000"
        variants = [
            {"unknown": original}, {"articles": original + ["https://example.com"]},
            {"articles": wrong_timeout}, {"articles": original + ["--realtime"]},
            {"articles": original + ["--delay-ms", "3000"]}, {"articles": "fetch"},
        ]
        config = self.root / "invalid.json"
        self.args.category_config = config
        for value in variants:
            with self.subTest(value=value):
                config.write_text(json.dumps(value))
                with self.assertRaises(ValueError):
                    self.run_profile()
        self.version.assert_not_called()
        self.collect.assert_not_called()

    def test_cli_registers_profile(self):
        from moli_benchmark.cli import build_parser
        args = build_parser().parse_args([
            "lexbench-web-fetch", "--dataset", str(self.source), "--moli-bin", str(self.binary),
            "--native-dns-library", str(self.library), "--output-dir", str(self.args.output_dir),
            "--prepare-only",
        ])
        self.assertIs(args.func, profile.run)
        self.assertTrue(args.prepare_only)


if __name__ == "__main__":
    unittest.main()
