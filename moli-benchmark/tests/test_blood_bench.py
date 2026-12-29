from __future__ import annotations

import contextlib
import csv
import hashlib
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from moli_benchmark import blood_bench as bench
from moli_benchmark import cli
from moli_benchmark.versions import sha256_file


class BloodBenchScoringTests(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        # Keep non-batch tasks much slower than the 80 waves.
        events = []
        for cycle in range(5):
            for task in ("books", "dom", "api", "click"):
                events.append({"task": task, "r": cycle, "ok": True, "ms": 500})
            for wave in range(16):
                events.append(
                    {
                        "task": "batch",
                        "r": cycle,
                        "w": wave,
                        "ok": True,
                        "ms": cycle * 16 + wave + 1,
                    }
                )
        self.data = {
            "key": "moli",
            "rounds": 5,
            "waves": 16,
            "viewport": [1280, 720],
            "started": "2026-12-28T00:00:00Z",
            "elapsed": 20000,
            "events": events,
            "requests": {"catalog": 25, "rows": 5, "api": 120, "lot": 320},
            "frames": [{"t": i, "captureMs": i + 1, "ok": True} for i in range(4)],
            "graphics": {"error": "No WebGL 2 context"},
        }
        for i in range(4):
            (self.root / f"frame-{i}.png").touch()

    def score(self):
        (self.root / "metrics.json").write_text(json.dumps(self.data))
        return bench.score(self.root, "moli")

    def test_uses_only_batch_time_and_nearest_rank(self) -> None:
        row, waves = self.score()
        self.assertEqual(waves, list(range(1, 81)))
        self.assertEqual(row["jobs_s"], 320000 / sum(waves))
        self.assertEqual(row["wave_p95_ms"], 76)
        self.assertEqual(row["cycle_ms"], 2000)
        self.assertEqual(row["capture_ms"], 2.5)
        self.assertEqual(row["graphics"], "No WebGL 2 context")

    def test_partial_or_incorrect_runs_are_not_scored(self) -> None:
        original = json.dumps(self.data)
        for change in (
            lambda d: d["events"].pop(),
            lambda d: d["events"][4].update(w=1),
            lambda d: d["events"][0].update(ok=False),
            lambda d: d["events"][-1].update(ms=float("nan")),
            lambda d: d["requests"].update(lot=319),
            lambda d: d["frames"][1].update(ok=False),
            lambda d: d.update(viewport=[800, 600]),
            lambda d: d.update(error="Deadline"),
        ):
            self.data = json.loads(original)
            change(self.data)
            with self.subTest(change=change), self.assertRaises(ValueError):
                self.score()
        self.data = json.loads(original)
        (self.root / "frame-2.png").unlink()
        with self.assertRaises(ValueError):
            self.score()

    def test_workload_is_pinned(self) -> None:
        self.assertEqual(
            sha256_file(bench.ROOT / "driver/fixture.mjs"),
            "d1a93d53589c5f90a0fd2f671c3470122a58a8f03f2fc161c04a93d537860e27",
        )
        self.assertEqual(
            sha256_file(bench.ROOT / "driver/measure.mjs"),
            "de91029e3c02a49f1de1ef0628dddc71688c141d97dd7f218f1e31e305e105cf",
        )
        self.assertEqual(
            sha256_file(bench.ROOT / "site.mjs"),
            "a1489b18549a1d471d293e27c4995e67d577cda9ca134e479239ac629748a895",
        )
        # The HTML whitespace is part of the parser workload.
        digest = hashlib.sha256()
        for name in bench.CATALOG:
            content = (bench.ROOT / name).read_bytes()
            digest.update(content)
            if name.endswith(".html"):
                self.assertEqual(content.count(b'class="product_pod"'), 20)
            else:
                self.assertEqual(len(json.loads(content)), 20)
        self.assertEqual(
            digest.hexdigest(),
            "416a6d348e02382eff08e44d094f2c12db99876cf1b74945bbe7dc6de6c62156",
        )


class BloodBenchRunnerTests(unittest.TestCase):
    def test_rotate_and_mirror(self) -> None:
        names = ["moli", "chrome", "base"]
        self.assertEqual(bench.launch_order(names, 0), names)
        self.assertEqual(bench.launch_order(names, 1), names[::-1])
        self.assertEqual(bench.launch_order(names, 2), ["chrome", "base", "moli"])
        self.assertEqual(bench.launch_order(names, 3), ["moli", "base", "chrome"])

    def test_pairs_by_run_and_takes_median_of_ratios(self) -> None:
        rows = []
        for name, speeds in [("moli", [110, 400, 500]), ("chrome", [100, 200, 500])]:
            for i, speed in enumerate(speeds):
                rows.append(
                    {
                        "target": name,
                        "run": i,
                        "status": "ok",
                        "graphics": "unverified",
                        **dict.fromkeys(bench.METRICS, speed),
                    }
                )
        rows.extend(
            [
                {**rows[0], "run": 3, "jobs_s": 2000},
                {"target": "chrome", "run": 3, "status": "failed"},
                {"target": "chrome", "run": 2, "status": "excluded"},
            ]
        )
        summary = bench.aggregate(["moli", "chrome"], rows)
        (pair,) = summary["comparisons"]
        self.assertEqual((pair["pairs"], pair["wins"]), (3, 2))
        self.assertAlmostEqual(pair["gain_pct"], 10.0)
        self.assertEqual(summary["gate_failures"], 1)
        self.assertEqual(summary["excluded"], 1)

    def test_variant_names_cannot_override_targets_or_change_output_paths(self) -> None:
        for name in ("chrome", "moli", "../escape", "", "two words"):
            with self.subTest(name=name), self.assertRaises(ValueError):
                bench._binaries({}, (), [f"{name}={sys.executable}"])

    def test_chrome_only_does_not_require_moli(self) -> None:
        with (
            tempfile.TemporaryDirectory() as tmp,
            patch.object(cli, "moli_binary", side_effect=AssertionError),
            patch("moli_benchmark.targets.moli_binary", side_effect=AssertionError),
            patch.object(
                cli,
                "collect_versions",
                side_effect=lambda _, targets: {"targets": targets},
            ),
            patch.object(cli, "collect_environment", return_value={}),
            patch.object(bench, "_dependencies", return_value={}),
            patch.object(
                bench, "_launch", side_effect=RuntimeError("browser timed out")
            ) as launch,
            contextlib.redirect_stderr(io.StringIO()),
            contextlib.redirect_stdout(io.StringIO()),
        ):
            code = cli.main(
                [
                    "blood-bench",
                    "--target",
                    "chrome",
                    "--chrome-bin",
                    sys.executable,
                    "--runs",
                    "1",
                    "--output-dir",
                    tmp,
                ]
            )
            self.assertEqual(code, 1)
            launch.assert_called_once()
            self.assertEqual(launch.call_args.args[1], "chromium")
            versions = json.loads((Path(tmp) / "versions.json").read_text())
            self.assertEqual(list(versions["targets"]), ["chrome"])

    def test_cli_modes_write_only_valid_waves_and_return_failure(self) -> None:
        matrix = {"moli": {"path": sys.executable}, "chrome": {"path": sys.executable}}
        sample = {"graphics": "unverified", **dict.fromkeys(bench.METRICS, 1)}
        for args in (["blood-bench"], ["run", "--suite", "blood-bench"]):
            with (
                self.subTest(args=args),
                tempfile.TemporaryDirectory() as tmp,
                patch.object(cli, "_write_metadata", return_value=matrix),
                patch.object(cli, "collect_versions", return_value={"targets": matrix}),
                patch.object(bench, "_dependencies", return_value={}),
                patch.object(
                    bench,
                    "_launch",
                    side_effect=[
                        (dict(sample, cpu_idle_pct=90), [99] * 80),
                        (dict(sample, cpu_idle_pct=95), [1] * 80),
                        RuntimeError("browser timed out"),
                    ],
                ),
                contextlib.redirect_stderr(io.StringIO()),
                contextlib.redirect_stdout(io.StringIO()),
            ):
                code = cli.main(
                    [
                        *args,
                        "--output-dir",
                        tmp,
                        "--moli-bin",
                        sys.executable,
                        "--runs",
                        "1",
                        "--blood-bench-quiet",
                    ]
                )
                self.assertEqual(code, 1)
                root = Path(tmp)
                suite = root / "blood-bench"
                inputs = json.loads((suite / "inputs.json").read_text())
                for name in bench.CATALOG:
                    self.assertEqual(
                        inputs["files"][name], sha256_file(bench.ROOT / name)
                    )
                with (suite / "runs.csv").open() as f:
                    self.assertEqual(
                        [r["status"] for r in csv.DictReader(f)],
                        ["excluded", "ok", "failed"],
                    )
                with (suite / "waves.csv").open() as f:
                    self.assertEqual([r["ms"] for r in csv.DictReader(f)], ["1"] * 80)
                report = json.loads((root / "report-data.json").read_text())
                (result,) = report["summaries"]
                self.assertEqual(result["gate_failures"], 1)
                self.assertIsNone(result["comparisons"][0]["gain_pct"])
                self.assertIn(
                    "blood-bench/paired.csv",
                    report["artifact_paths_by_suite"]["blood-bench"],
                )
                html = (root / "index.html").read_text()
                self.assertIn("blood-bench throughput", html)
                self.assertNotIn("cdn.jsdelivr.net", html)
