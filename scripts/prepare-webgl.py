#!/usr/bin/env python3
"""Stage the optional SwiftShader Vulkan driver for WebGL tests and software bundles.

Native GPU builds link ANGLE statically and do not need this step. The helper
only selects this driver when MOLI_WEBGL_BACKEND=swiftshader is requested.
"""

import argparse
import hashlib
import platform
import shutil
import sys
import tempfile
import urllib.request
import zipfile
from pathlib import Path

VERSION = "145.0.7632.116"
SHA256 = {
    "linux64": "63639ee23e089a1138653026648adcb3c0e5de6e7de57a15d0a13a428b5d9153",
    "win64": "19b91ef68f5c5aef2ff0541c42e7873d9986810043ac6945ac91e269196a1b96",
    "mac-x64": "a5e76785486e955d2fad96b3d626a7eaa5b047c0366a353894a8fdddb3ecd21b",
    "mac-arm64": "c40545c6a1bb89cf8d50dfaaa7d02aa414b063fe05bd21bf7a0b66205e4122e9",
}
SWIFTSHADER = {
    "linux64": "libvk_swiftshader.so",
    "win64": "vk_swiftshader.dll",
    "mac": "libvk_swiftshader.dylib",
}


def package_molio(directory, target, members, path):
    """Bundle just the desktop executable, notices and verified runtime files."""
    exe = directory / ("molio.exe" if target == "win64" else "molio")
    if not exe.is_file():
        raise SystemExit(f"Build molio first, missing {exe}")
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=path.parent) as tmp:
        package = Path(tmp) / "molio.zip"
        with zipfile.ZipFile(
            package, "w", zipfile.ZIP_DEFLATED, compresslevel=2
        ) as out:
            out.write(exe, exe.name)
            for license_name in ("LICENSE-APACHE", "LICENSE-MIT"):
                out.write(
                    Path(__file__).resolve().parents[1] / license_name, license_name
                )
            for name in sorted(members):
                out.write(directory / "swiftshader" / name, f"swiftshader/{name}")
        package.replace(path)
    print(f"Packaged Molio and SwiftShader {VERSION} for {target} in {path}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "directory",
        type=Path,
        help="Directory containing moli or molio, e.g. target/release",
    )
    parser.add_argument("--target", choices=SHA256)
    parser.add_argument(
        "--archive", type=Path, help="Use a local Chrome for Testing ZIP"
    )
    parser.add_argument(
        "--package-molio",
        type=Path,
        metavar="ZIP",
        help="Also bundle the existing desktop molio executable and verified SwiftShader driver",
    )
    opts = parser.parse_args()
    arch = platform.machine().lower().replace("amd64", "x86_64")
    target = opts.target or {
        ("linux", "x86_64"): "linux64",
        ("win32", "x86_64"): "win64",
        ("darwin", "x86_64"): "mac-x64",
        ("darwin", "arm64"): "mac-arm64",
    }.get((sys.platform, arch))
    if not target:
        parser.error("No pinned SwiftShader driver for this platform")
    root = f"chrome-headless-shell-{target}"
    url = f"https://storage.googleapis.com/chrome-for-testing-public/{VERSION}/{target}/{root}.zip"
    opts.directory.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=opts.directory) as tmp:
        archive = opts.archive
        if not archive:
            archive = Path(tmp) / "headless-shell.zip"
            with (
                urllib.request.urlopen(url, timeout=120) as stream,
                archive.open("wb") as out,
            ):
                shutil.copyfileobj(stream, out)
        hasher = hashlib.sha256()
        with archive.open("rb") as f:
            for chunk in iter(lambda: f.read(1024 * 1024), b""):
                hasher.update(chunk)
        if hasher.hexdigest() != SHA256[target]:
            raise SystemExit("Chrome for Testing archive checksum mismatch")
        stage = Path(tmp) / "swiftshader"
        stage.mkdir()
        driver = SWIFTSHADER["mac" if target.startswith("mac-") else target]
        with zipfile.ZipFile(archive) as files:
            for name in [
                driver,
                "LICENSE.headless_shell",
                "vk_swiftshader_icd.json",
            ]:
                with (
                    files.open(f"{root}/{name}") as src,
                    (stage / name).open("wb") as dst,
                ):
                    shutil.copyfileobj(src, dst)
        (stage / "VERSION").write_text(f"{url}\n{SHA256[target]}\n")
        dest = opts.directory / "swiftshader"
        members = [p.name for p in stage.iterdir()]
        if not dest.exists():
            stage.rename(dest)
            print(f"SwiftShader {VERSION} for {target} staged in {dest}")
        elif not (
            (dest / "VERSION").is_file()
            and (dest / "VERSION").read_bytes() == (stage / "VERSION").read_bytes()
            and all(
                (dest / p.name).is_file()
                and (dest / p.name).read_bytes() == p.read_bytes()
                for p in stage.iterdir()
            )
        ):
            raise SystemExit(f"{dest} already exists with different contents")
    if opts.package_molio:
        package_molio(opts.directory, target, members, opts.package_molio)


if __name__ == "__main__":
    main()
