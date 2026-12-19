"""Bundle the notices shipped by the locked V8 dependency for a mobile SDK."""

import json
from pathlib import Path
import shutil
import subprocess
import sys


def main(target, output):
    metadata = json.loads(subprocess.check_output([
        "cargo", "metadata", "--locked", "--format-version", "1",
        "--filter-platform", target,
    ]))
    (v8,) = (p for p in metadata["packages"] if p["name"] == "v8")
    licenses = Path(v8["manifest_path"]).parent / "moli-licenses"
    shutil.copytree(licenses, output, dirs_exist_ok=True)


if __name__ == "__main__":
    main(*sys.argv[1:])
