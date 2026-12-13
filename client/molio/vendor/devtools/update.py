"""Repack the built, unmodified DevTools frontend from a local upstream build."""

import argparse
import concurrent.futures
import gzip
import hashlib
import pathlib
import tarfile
import urllib.request

ROOT = pathlib.Path(__file__).parent
REVISION = "40da9a2f224cd64c35cc55d804891e70885339ba"
INDEX = ROOT / "resources.txt"


def fetch(base, name):
    url = base.rstrip("/") + "/devtools/" + name
    local = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    with local.open(url, timeout=30) as response:
        data = response.read()
    if not data:
        raise ValueError(f"No data for {url}")
    return name, data


def package(files, source):
    # Independently addressable gzip members. Serve slices straight from the
    # executable without having to unpack the frontend or read a profile.
    bundle = bytearray()
    index = []
    dependencies = set()
    for path, data in files:
        if path.startswith("third_party/"):
            dependencies.add(path.split("/")[1])
        member = gzip.compress(data, compresslevel=9, mtime=0)
        index.append(f"{path} {len(member)} {hashlib.sha256(data).hexdigest()}\n")
        bundle.extend(member)

    notices = []
    covered = set()
    license_text = None
    with tarfile.open(source, "r|gz") as archive:
        for entry in archive:
            parts = entry.name.split("/")
            if parts[0] != f"devtools-frontend-{REVISION}":
                raise ValueError("Check the frontend revision")
            if not entry.isfile() or not parts[-1].startswith("LICENSE"):
                continue
            if len(parts) == 2:
                license_text = archive.extractfile(entry).read()
            elif parts[1:3] == ["front_end", "third_party"] and parts[3] in dependencies:
                covered.add(parts[3])
                notice = archive.extractfile(entry).read().decode()
                notices.append("/".join(parts[1:]) + "\n\n" + notice.strip())
    if not license_text or covered != dependencies:
        raise ValueError(f"Missing license or notices for {dependencies - covered}")
    (ROOT / "LICENSE").write_bytes(license_text)
    (ROOT / "NOTICE").write_text("\n\n".join(sorted(notices)) + "\n")
    (ROOT / "resources.gz").write_bytes(bundle)
    INDEX.write_text("".join(index))


def verify():
    blob = memoryview((ROOT / "resources.gz").read_bytes())
    names = set()
    for line in INDEX.read_text().splitlines():
        name, size, expected = line.split()
        member, blob = blob[:int(size)], blob[int(size):]
        actual = hashlib.sha256(gzip.decompress(member)).hexdigest()
        if actual != expected or name in names:
            raise ValueError(f"Unexpected or duplicate resource {name}")
        names.add(name)
    if blob or not {"devtools_app.html", "entrypoints/devtools_app/devtools_app.js"} <= names:
        raise ValueError("Incomplete index")
    print(f"Verified {len(names)} resources")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--verify", action="store_true", help="check the bundle offline")
    parser.add_argument("endpoint", nargs="?", help="loopback URL of upstream's remote debugging port")
    parser.add_argument("source", nargs="?", help="devtools-frontend source tar.gz for notices")
    args = parser.parse_args()
    if not args.verify:
        if not (args.endpoint and args.source):
            parser.error("specify an endpoint and archive, or --verify")
        paths = sorted({line.split()[0] for line in INDEX.read_text().splitlines()})
        with concurrent.futures.ThreadPoolExecutor(6) as pool:
            package(pool.map(lambda name: fetch(args.endpoint, name), paths), args.source)
    verify()
