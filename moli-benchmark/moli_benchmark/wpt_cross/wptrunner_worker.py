"""Run one upstream suite in an isolated Python process."""

from __future__ import annotations

import json
import os
import shutil
import sys
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from tempfile import TemporaryDirectory
from xml.sax.saxutils import escape


@contextmanager
def _configure_test_fonts(wpt_root: Path, work_dir: Path) -> Iterator[None]:
    # Synchronous geometry tests can run before /fonts/ahem.css finishes
    # loading its face. Give both products the WPT font for this run only.
    ahem = wpt_root / "fonts" / "Ahem.ttf"
    if sys.platform != "linux" or not ahem.is_file():
        yield
        return

    fonts = work_dir / "fonts"
    fonts.mkdir()
    shutil.copyfile(ahem, fonts / ahem.name)
    previous = os.environ.get("FONTCONFIG_FILE")
    # Fontconfig resolves relative file names against FONTCONFIG_PATH.
    inherited = previous or "fonts.conf"
    config = work_dir / "wpt-fonts.conf"
    config.write_text(
        f"<fontconfig><cachedir>{escape(str(work_dir / 'cache'))}</cachedir>"
        f"<include>{escape(inherited)}</include><dir>{escape(str(fonts))}</dir></fontconfig>",
        encoding="utf-8",
    )
    os.environ["FONTCONFIG_FILE"] = str(config)
    try:
        yield
    finally:
        if previous is None:
            os.environ.pop("FONTCONFIG_FILE", None)
        else:
            os.environ["FONTCONFIG_FILE"] = previous


def main(wpt_root: Path, events_path: Path, arguments: list[str]) -> int:
    sys.path.insert(0, str(wpt_root))
    from tools import localpaths  # noqa: F401
    from tools.serve import serve
    from wptrunner import wptcommandline, wptrunner
    from wptrunner_https import start_https_server

    serve.start_https_server = start_https_server

    # Register with the upstream product loader without installing the benchmark
    # or changing the WPT checkout and virtual environment.
    with (
        TemporaryDirectory(prefix="wpt-cross-product-") as registry,
        _configure_test_fonts(wpt_root, Path(registry)),
    ):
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
