"""Measure cold IDB discovery and OPFS replacement against equal, validated data.

The fixture builder only modifies its own disposable profiles, with the browser
stopped. Use --trace in a separate run to count distinct IDB files opened.
"""

import argparse
import hashlib
import json
import re
import shlex
import shutil
import sqlite3
import tempfile
from pathlib import Path

from pipe import Browser, server

IDB = """async seed => {
    const start = performance.now();
    const db = await new Promise((ok, no) => {
        const r = indexedDB.open('target', 1);
        r.onupgradeneeded = () => {
            if (!seed) throw Error('missing target');
            r.result.createObjectStore('items');
        };
        r.onsuccess = () => ok(r.result);
        r.onerror = () => no(r.error);
    });
    const first = performance.now() - start;
    if (!db.objectStoreNames.contains('items')) throw Error('missing store');
    db.close();
    return first;
}"""
ENUM = """(async () => {
    const start = performance.now();
    const list = await indexedDB.databases();
    if (!list.every(x => x.version === 1)) throw Error('wrong version');
    return {count: list.length, enum_ms: performance.now() - start};
})()"""
QUOTA = """(async () => {
    const start = performance.now();
    const first = await navigator.storage.estimate();
    const first_ms = performance.now() - start;
    const usage = first.usageDetails.indexedDB;
    const again = performance.now();
    const warm = await navigator.storage.estimate();
    if (!(usage > 0) || usage !== warm.usageDetails.indexedDB)
        throw Error('unstable or missing IDB usage');
    return {first_ms, warm_ms: performance.now() - again, usage};
})()"""
OPFS = """async seed => {
    const t = performance.now();
    const root = await navigator.storage.getDirectory();
    const f = await root.getFileHandle('00000', {create:seed});
    const first_ms = performance.now() - t;
    const data = new Uint8Array(4096);
    const samples = [];
    for (let i=0; i<(seed ? 1 : 100); i++) {
        data.fill(i);
        const start = performance.now();
        const w = await f.createWritable();
        await w.write(data);
        await w.close();
        samples.push(performance.now()-start);
    }
    const bytes = new Uint8Array(await (await f.getFile()).arrayBuffer());
    if (bytes.length !== data.length || !bytes.every(v=>v===data[0]))
        throw Error('readback mismatch');
    return {first_ms, samples};
}"""


def component(tag, data):
    return hashlib.sha256(
        b"moli-indexeddb-path-v1\0" + bytes([tag]) + len(data).to_bytes(8, "big") + data
    ).hexdigest()


def populate_idb(profile, count, siblings):
    db = next(profile.rglob("idb-lite/flat/live/*/*.sqlite"), None)
    flat = db is not None
    if not flat:
        db = next(profile.rglob("db.sqlite"))
    live = db.parents[1 if flat else 3]
    assert live.name == "live"
    connection = sqlite3.connect(db)
    owner = connection.execute("SELECT owner_key FROM database_info").fetchone()[0]
    connection.close()
    def filename(key, name, generation):
        base = live / component(1, key)
        if flat:
            return base / (hashlib.sha256(name.encode("utf-16be")).hexdigest() + ".sqlite")
        return base / component(2, name.encode()) / generation / "db.sqlite"

    assert db == filename(owner, "target", db.parent.name)
    for number in range(1, count + 1):
        name = f"n{number:05d}" if siblings else "target"
        key = owner if siblings else re.sub(rb":\d+;", f":{number};".encode(), owner)
        assert siblings or key != owner
        generation = number.to_bytes(16, "big")
        dest = filename(key, name, generation.hex())
        dest.parent.mkdir(parents=True, exist_ok=True)
        assert not dest.exists()
        copy = shutil.copyfile(db, dest)
        connection = sqlite3.connect(copy)
        with connection:
            connection.execute("PRAGMA synchronous=OFF")
            connection.execute("UPDATE database_info SET owner_key=?", (key,))
            connection.execute(
                "UPDATE database_metadata SET name=?, generation=?",
                (name.encode("utf-16be"), generation),
            )
        connection.close()
    return flat


def populate_opfs(profile, count):
    directory = next(profile.rglob("contents")).parent
    old = directory / "catalog.json"
    if old.exists():
        catalog = json.loads(old.read_text())
        for i in range(2, count + 1):
            catalog["entries"][str(i)] = dict(
                catalog["entries"]["1"],
                name=f"{i - 1:05d}",
                backingId=i + 1,
                versionId=i + 1,
                size=0,
            )
            (directory / "contents" / f"{i + 1:016x}.bin").touch(exist_ok=False)
        catalog.update(
            nextEntryId=count + 1, nextBackingId=count + 2, nextVersionId=count + 2
        )
        old.write_text(json.dumps(catalog, indent=2))
    else:
        db = directory / "catalog.sqlite"
        assert db.is_file()
        connection = sqlite3.connect(db)
        original = connection.execute("PRAGMA user_version").fetchone()[0] == 1
        insert = (
            "INSERT INTO nodes(parent,name,backing,version,modified) VALUES(0,?1,?2,?2,1)"
            if original
            else "INSERT INTO nodes(parent,name,backing) VALUES(0,?,?)"
        )
        with connection:
            for i in range(2, count + 1):
                (directory / "contents" / f"{i:016x}.bin").touch(exist_ok=False)
                connection.execute(insert, (f"{i - 1:05d}", i))
        connection.close()
    return directory


def count_files(directory):
    if (directory / "catalog.json").exists():
        return len(json.loads((directory / "catalog.json").read_text())["entries"]) - 1
    db = sqlite3.connect(directory / "catalog.sqlite")
    size = db.execute("SELECT COUNT(*) FROM nodes WHERE parent=0").fetchone()[0]
    db.close()
    return size


def trace_wrapper(root, binary):
    script = root / "trace"
    script.write_text(
        "#!/bin/sh\nexec strace -D -q -f -e trace=openat -o "
        + shlex.quote(str(root / "files.log"))
        + " "
        + shlex.quote(str(binary))
        + ' "$@"\n'
    )
    script.chmod(0o700)
    return script


def opened(root):
    # Exclude WAL and SHM, and count distinct main database files only.
    return len(
        set(
            re.findall(
                r'"([^"]*/idb-lite/(?:flat/)?live/[^"]+\.sqlite)"',
                (root / "files.log").read_text(),
            )
        )
    )


def measure(root, binary, url, kind, n, trace):
    profile = root / "profile"
    opfs = kind == "opfs"
    js = OPFS if opfs else IDB
    with Browser(binary, profile, root) as b:
        b.navigate(url + "/")
        b.evaluate(f"({js})(true)")
    if opfs:
        directory = populate_opfs(profile, n)
        assert count_files(directory) == n
    else:
        flat = populate_idb(profile, n, kind in ("siblings", "quota"))
    with Browser(trace_wrapper(root, binary) if trace else binary, profile, root) as b:
        b.navigate(url + "/")
        if kind == "quota":
            result = b.evaluate(QUOTA)
            if trace:
                result["files_first"] = opened(root)
                if flat:
                    assert result["files_first"] == 0, result
        else:
            result = b.evaluate(f"({js})(false)")
        if not opfs and kind != "quota":
            result = {"first_ms": result}
            if trace:
                result["files_first"] = opened(root)
                if flat:
                    assert result["files_first"] == 1, result
            else:
                b.memory()
                result["first_pss_kib"] = b.out["pss_kib"]
            result.update(b.evaluate(ENUM))
            assert result["count"] == (n + 1 if kind == "siblings" else 1)
            if trace:
                result["files_total"] = opened(root)
                if flat:
                    assert result["files_total"] == result["count"], result
        if not trace:
            b.memory()
    if opfs:
        assert count_files(directory) == n
    return dict(result, **b.out)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=Path)
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--trace", action="store_true")
    parser.add_argument("--smoke", action="store_true")
    args = parser.parse_args()
    s, url = server()
    try:
        for i in range(args.rounds):
            for case, sizes in [
                ("owners", (0, 100, 1000)),
                ("siblings", (100, 1000)),
                ("quota", (100, 1000)),
                ("opfs", () if args.trace else (100, 1000, 10000)),
            ]:
                for n in (10,) if args.smoke and sizes else sizes:
                    for version in ("main", "candidate")[:: (-1) ** i]:
                        with tempfile.TemporaryDirectory() as tmp:
                            values = measure(
                                Path(tmp),
                                args.binaries.resolve() / version,
                                url,
                                case,
                                n,
                                args.trace,
                            )
                            print(
                                json.dumps(
                                    dict(
                                        pair=i + 1,
                                        version=version,
                                        case=case,
                                        n=n,
                                        trace=args.trace,
                                        **values,
                                    )
                                ),
                                flush=True,
                            )
    finally:
        s.shutdown()
