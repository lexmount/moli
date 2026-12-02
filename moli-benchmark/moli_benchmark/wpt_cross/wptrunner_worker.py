"""Run one upstream suite in an isolated Python process."""

from __future__ import annotations

import json
import sys
from pathlib import Path
from tempfile import TemporaryDirectory


def main(wpt_root: Path, events_path: Path, arguments: list[str]) -> int:
    sys.path.insert(0, str(wpt_root))
    from tools import localpaths  # noqa: F401
    from tools.serve import serve
    from wptrunner import wptcommandline, wptrunner
    from wptrunner_https import start_https_server

    serve.start_https_server = start_https_server

    # Register with the upstream product loader without installing the benchmark
    # or changing the WPT checkout and virtual environment.
    with TemporaryDirectory(prefix="wpt-cross-product-") as registry:
        metadata = Path(registry) / "moli_wpt_cross-0.1.dist-info"
        metadata.mkdir()
        (metadata / "METADATA").write_text("Name: moli-wpt-cross\nVersion: 0.1\n", encoding="utf-8")
        (metadata / "entry_points.txt").write_text(
            "[wptrunner.products]\nmoli = wptrunner_product:get_product\n", encoding="utf-8"
        )
        sys.path.insert(0, registry)

        options = vars(wptcommandline.create_parser().parse_args(arguments))
        wptcommandline.check_args(options)
        logger = wptrunner.setup_logging(options, {})
        with events_path.open("w", encoding="utf-8", buffering=1) as events:
            def record(event):
                if event["action"] in {"suite_start", "test_start", "test_end", "suite_end"}:
                    events.write(json.dumps(event) + "\n")

            logger.add_handler(record)
            return wptrunner.start(**options)


if __name__ == "__main__":
    sys.exit(main(Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3:]))
