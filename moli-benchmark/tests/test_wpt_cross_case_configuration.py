from __future__ import annotations

from wpt_cross_test_support import *


class WptCrossCaseConfigurationTests(WptCrossTestCase):
    def test_parser_exposes_configurable_parallelism(self) -> None:
        parser = _build_parser()
        help_text = parser.format_help()

        self.assertEqual(WPT_CROSS_PARALLELISM, 50)
        self.assertNotIn("--case-timeout", help_text)
        self.assertNotIn("--case-timeout-engine", help_text)
        self.assertIn("--parallelism", help_text)
        self.assertNotIn("--cdp-parallelism", help_text)
        self.assertNotIn("--run-order", parser.format_help())
        self.assertNotIn("--shuffle-seed", parser.format_help())
        required = [
            "--wpt-root",
            "/tmp/wpt",
            "--engine",
            "moli",
            "--output-dir",
            "/tmp/out",
        ]
        self.assertEqual(parser.parse_args(required).parallelism, 50)
        self.assertEqual(
            parser.parse_args([*required, "--parallelism", "7"]).parallelism,
            7,
        )
    def test_layout_profiles_are_explicit_and_keep_fixed_parallelism(self) -> None:
        parser = _build_parser()
        args = parser.parse_args(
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

        self.assertEqual(args.profile, "layout")
        self.assertEqual(
            LAYOUT_PROFILE_DIR_PREFIXES,
            (
                "css/css-flexbox",
                "css/css-grid",
                "css/css-sizing",
                "css/cssom-view",
            ),
        )
        self.assertEqual(
            (LAYOUT_VIEWPORT.width, LAYOUT_VIEWPORT.height),
            (800, 600),
        )
        self.assertEqual(LAYOUT_VIEWPORT.device_scale_factor, 1.0)
        self.assertEqual(WPT_CROSS_PARALLELISM, 50)
    def test_all_profile_matrix_deduplicates_default_and_layout_cases(self) -> None:
        semantic = WptCase("css/cssom-view/shared.html")
        duplicate_layout = WptCase("css/cssom-view/shared.html")
        reftest = WptCase(
            "css/css-grid/reference.html",
            test_type="reftest",
            references=(
                ReftestReference("css/css-grid/reference-ref.html", "=="),
            ),
        )

        merged = _deduplicate_cases([semantic, duplicate_layout, reftest])

        self.assertEqual(
            [case.case_path for case in merged],
            ["css/css-grid/reference.html", "css/cssom-view/shared.html"],
        )
        self.assertEqual(merged[0].test_type, "reftest")
    def test_manifest_reftest_enumeration_supports_relations_fuzzy_and_filters(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)

            def write_document(rel: str, body: str = "<!doctype html><p>static</p>") -> None:
                path = root / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(body, encoding="utf-8")

            documents = {
                "css/css-flexbox/static.html": "<!doctype html><meta name=timeout content=long><p>test</p>",
                "css/css-flexbox/ref.html": "<!doctype html><p>reference</p>",
                "css/css-flexbox/notref.html": "<!doctype html><p>not reference</p>",
                "css/css-flexbox/animation/dynamic.html": "<!doctype html><style>p { animation: pulse 1s }</style>",
                "css/css-flexbox/media.html": "<!doctype html><video></video>",
                "css/css-flexbox/server.html": "<!doctype html><script src='/handler.py'></script>",
                "css/css-flexbox/protocol.h2.html": "<!doctype html><p>h2</p>",
                "css/css-flexbox/driver.html": "<!doctype html><p>driver</p>",
            }
            for rel, body in documents.items():
                write_document(rel, body)

            reftests: dict[str, object] = {}

            def add_manifest_item(rel: str, item: list[object]) -> None:
                node = reftests
                parts = rel.split("/")
                for part in parts[:-1]:
                    child = node.setdefault(part, {})
                    assert isinstance(child, dict)
                    node = child
                node[parts[-1]] = ["sha", item]

            add_manifest_item(
                "css/css-flexbox/static.html",
                [
                    None,
                    [
                        ["/css/css-flexbox/ref.html", "=="],
                        ["/css/css-flexbox/notref.html", "!="],
                    ],
                    {
                        "timeout": "long",
                        "fuzzy": [
                            [None, [[0, 1], [0, 2]]],
                            [
                                [
                                    "/css/css-flexbox/static.html",
                                    "/css/css-flexbox/notref.html",
                                    "!=",
                                ],
                                [[0, 3], [0, 4]],
                            ],
                        ],
                    },
                ],
            )
            for rel in (
                "css/css-flexbox/animation/dynamic.html",
                "css/css-flexbox/media.html",
                "css/css-flexbox/server.html",
                "css/css-flexbox/protocol.h2.html",
            ):
                add_manifest_item(
                    rel,
                    [None, [["/css/css-flexbox/ref.html", "=="]], {}],
                )
            add_manifest_item(
                "css/css-flexbox/driver.html",
                [
                    None,
                    [["/css/css-flexbox/ref.html", "=="]],
                    {"testdriver": True},
                ],
            )
            (root / "MANIFEST.json").write_text(
                json.dumps(
                    {
                        "version": 9,
                        "url_base": "/",
                        "items": {"reftest": reftests},
                    }
                ),
                encoding="utf-8",
            )

            cases = enumerate_reftest_cases(
                root,
                dir_prefixes=("css/css-flexbox",),
            )

            self.assertEqual([case.case_path for case in cases], ["css/css-flexbox/static.html"])
            case = cases[0]
            self.assertEqual(case.test_type, "reftest")
            self.assertEqual(
                case.references,
                (
                    ReftestReference(
                        "css/css-flexbox/ref.html",
                        "==",
                        FuzzyTolerance((0, 1), (0, 2)),
                    ),
                    ReftestReference(
                        "css/css-flexbox/notref.html",
                        "!=",
                        FuzzyTolerance((0, 3), (0, 4)),
                    ),
                ),
            )
            self.assertEqual(
                explicit_reftest_case(root, "css/css-flexbox/static.html"),
                case,
            )
    def test_fixed_run_schedule_is_deterministic(self) -> None:
        cases = [
            "html/browsers/a.html",
            "html/browsers/b.html",
            "content-security-policy/navigation/a.html",
            "content-security-policy/navigation/b.html",
            "trusted-types/reporting/a.html",
            "trusted-types/reporting/b.html",
        ]

        scheduled_a, metadata_a = build_run_schedule(
            cases,
            case_path=lambda case: case,
        )
        scheduled_b, metadata_b = build_run_schedule(
            cases,
            case_path=lambda case: case,
        )

        self.assertEqual(scheduled_a, scheduled_b)
        self.assertEqual(metadata_a, metadata_b)
        self.assertCountEqual(scheduled_a, cases)
        self.assertNotEqual(scheduled_a, cases)
        self.assertEqual(metadata_a["mode"], "fixed-prefix-balanced-shuffle")
        self.assertEqual(metadata_a["seed"], FIXED_RUN_SHUFFLE_SEED)
        buckets = [case.split("/", 1)[0] for case in scheduled_a]
        self.assertTrue(all(left != right for left, right in zip(buckets, buckets[1:])))
