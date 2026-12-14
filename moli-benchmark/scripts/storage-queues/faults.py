"""Inject corrupt headers and index pages, permissions and SQLite conflicts into disposable fixtures."""

import json
import os
import shlex
import shutil
import sqlite3
import sys
import tempfile
from pathlib import Path

from pipe import Browser, server

PROBE = """async write => {
    const open = name => new Promise((ok,no)=>{
        const req=indexedDB.open(name,1);
        req.onupgradeneeded=()=>req.result.createObjectStore('os');
        req.onsuccess=()=>ok(req.result);
        req.onerror=()=>no(req.error);
    });
    if (write) {
        document.cookie='key=value; Path=/; Max-Age=10000';
        localStorage.setItem('test','value');
        await navigator.storageBuckets.open('named');
        await (await caches.open('cache')).put('/key',new Response('value'));
        for (const name of ['db','sibling']) (await open(name)).close();
        const root=await navigator.storage.getDirectory();
        const file=await root.getFileHandle('file',{create:true});
        const w=await file.createWritable(); await w.write('value'); await w.close();
        await navigator.serviceWorker.register('/sw.js');
        await navigator.serviceWorker.ready;
    }
    const names=(await indexedDB.databases()).map(x=>x.name);
    const root=await navigator.storage.getDirectory();
    let file;
    try {
        file=await root.getFileHandle('file');
    } catch (e) {
        if(e.name!=='NotFoundError') throw e;
    }
    return {
        cookie: document.cookie.includes('key=value'),
        local: localStorage.getItem('test')==='value',
        sw: !!(await navigator.serviceWorker.getRegistration()),
        bucket: (await navigator.storageBuckets.keys()).includes('named'),
        cache: await (await caches.match('/key'))?.text() === 'value',
        db: names.includes('db'),
        sibling: names.includes('sibling'),
        opfs: !!file && await (await file.getFile()).text()==='value',
    };
}"""


def visit(binary, url, profile, seed=False):
    with Browser(binary, profile, profile.parent) as b:
        b.navigate(url + "/")
        return b.evaluate(f"({PROBE})({json.dumps(seed)})")


def names(path):
    db = sqlite3.connect(path)
    try:
        return (
            db.execute("SELECT name FROM database_metadata")
            .fetchone()[0]
            .decode("utf-16be")
        )
    finally:
        db.close()


def damage_version_index(path):
    db = sqlite3.connect(path)
    try:
        page_size = db.execute("PRAGMA page_size").fetchone()[0]
        page = db.execute(
            """SELECT rootpage FROM sqlite_schema s
               WHERE tbl_name='versions' AND type='index'
               AND (SELECT group_concat(name) FROM pragma_index_info(s.name))='version_id'"""
        ).fetchone()[0]
        assert page > 1
    finally:
        db.close()
    with path.open("r+b") as f:
        f.seek((page - 1) * page_size)
        f.write(b"\xff")
    db = sqlite3.connect(path)
    try:
        assert db.execute("PRAGMA application_id").fetchone()[0] != 0
        assert db.execute("PRAGMA user_version").fetchone()[0] == 4
        try:
            db.execute("SELECT coalesce(max(version_id), 0) FROM versions").fetchone()
        except sqlite3.DatabaseError as error:
            assert error.sqlite_errorcode & 255 == sqlite3.SQLITE_CORRUPT
        else:
            raise AssertionError("allocator query did not encounter the damaged index")
    finally:
        db.close()


def check_idb_schema(binary, root, url, seed, target):
    profile = shutil.copytree(seed, root / "schema")
    file = profile / target
    db = sqlite3.connect(file)
    try:
        db.execute("PRAGMA ignore_check_constraints=ON")
        assert db.execute("UPDATE object_stores SET name=X'00'").rowcount == 1
        db.commit()
    finally:
        db.close()
    with Browser(binary, profile, root) as b:
        b.navigate(url + "/")
        result = b.evaluate("""(async () => {
            const names = async () => (await indexedDB.databases()).map(x=>x.name).sort();
            const check = name => new Promise(resolve => {
                const req = indexedDB.open(name);
                req.onerror = e => { e.preventDefault(); resolve('failed'); };
                req.onupgradeneeded = () => req.result.createObjectStore('replacement');
                req.onsuccess = () => {
                    const db = req.result;
                    resolve(Array.from(db.objectStoreNames));
                    db.close();
                };
            });
            return [await names(), await check('db'), await names(),
                    await check('sibling'), await check('db'), await names()];
        })()""")
    both = ["db", "sibling"]
    assert result == [both, "failed", ["sibling"], ["os"], ["replacement"], both], result
    assert visit(binary, url, profile)["db"]
    print(json.dumps({"damaged": "idb-schema", "opens": result}), flush=True)


def run(binary, root, url, second):
    seed = root / "seed"
    good = visit(binary, url, seed, True)
    assert all(good.values()), good
    assert visit(binary, url, seed) == good
    paths = {
        "cookie": "cookies.sqlite",
        "local": "localstorage.sqlite",
        "sw": "service-worker-resources.sqlite",
        "bucket": "storage-buckets-v4.sqlite",
        "cache": "storage-buckets-v4.cache.sqlite",
        "opfs": "catalog.sqlite",
        "db": "idb-lite/flat/live/*/*.sqlite",
    }
    targets = {
        key: next(
            p for p in seed.rglob(name) if key != "db" or names(p) == key
        ).relative_to(seed)
        for key, name in paths.items()
    }
    idb_creation_retry(binary, root, url, targets["db"])
    assert visit(binary, second, seed, True) == good
    for fault in [*targets, "sw-index"]:
        key = "sw" if fault == "sw-index" else fault
        profile = shutil.copytree(seed, root / fault)
        file = profile / targets[key]
        if fault == "sw-index":
            damage_version_index(file)
        else:
            file.write_bytes(b"not a database")
        actual = visit(binary, url, profile)
        missing = {k for k in good if not actual[k]}
        expected = {key, "cache"} if key == "bucket" else {key}
        assert missing == expected, (key, actual, missing, expected)
        # Shared files affect both origins. IDB names and OPFS directories
        # are local to the selected owner.
        other = visit(binary, second, profile)
        expected_other = set() if key in ("opfs", "db") else expected
        assert {k for k in good if not other[k]} == expected_other, (key, other)

        assert visit(binary, url, profile, True) == good
        assert visit(binary, url, profile) == good
        assert visit(binary, url, seed) == good
        print(
            json.dumps({"damaged": fault, "missing": sorted(missing), "rewrite": "ok"}),
            flush=True,
        )

    check_idb_schema(binary, root, url, seed, targets["db"])
    for condition in ("missing", "truncated"):
        profile = shutil.copytree(seed, root / condition)
        live = next(p for p in (profile / targets["db"]).parents if p.name == "live")
        marker = live.parent / "format.json"
        if condition == "missing":
            marker.unlink()
        else:
            marker.write_bytes(b'{"backend":"indexeddb","layout":')
        assert visit(binary, url, profile) == good
        assert visit(binary, second, profile) == good
        print(json.dumps({"format": condition, "healthy_origins": 2}), flush=True)

    # Check that a temporary error is not treated as corruption. Keep the
    # page alive while restoring access to the original file.
    for cause in ("busy", "permission"):
        if cause == "permission" and not os.geteuid():
            continue
        file = next(seed.rglob(paths["local"]))
        if cause == "busy":
            blocker = sqlite3.connect(file)
            blocker.execute("PRAGMA locking_mode=EXCLUSIVE")
            blocker.execute("BEGIN EXCLUSIVE")
            blocker.execute("SELECT count(*) FROM sqlite_schema").fetchone()
        else:
            file.chmod(0)
        try:
            with Browser(binary, seed, root) as b:
                b.navigate(url + "/")
                access = """(()=>{try{return localStorage.getItem('test')}catch(e){return e.name}})()"""
                error = b.evaluate(access)
                assert error not in ("value", None), error
                if cause == "busy":
                    blocker.close()
                else:
                    file.chmod(0o600)
                assert b.evaluate(access) == "value"
                print(
                    json.dumps({"cause": cause, "error": error, "retry": "ok"}),
                    flush=True,
                )
        finally:
            if cause == "busy":
                blocker.close()
            else:
                file.chmod(0o600)


def fail_wal_writes(binary, root, path, *, once=False):
    wal = Path(str(path) + "-wal")
    log = root / "fault.log"
    runner = root / "trace"
    runner.write_text(
        "#!/bin/sh\nexec "
        + shlex.join(
            [
                "strace",
                "-D",
                "-qq",
                "-f",
                *(["--syscall-limit=1"] if once else []),
                "-P",
                str(wal),
                "-e",
                "trace=pwrite64",
                "-e",
                "inject=pwrite64:error=ENOSPC",
                "-o",
                str(log),
                str(binary),
            ]
        )
        + ' "$@"\n'
    )
    runner.chmod(0o700)
    return runner, log


def idb_creation_retry(binary, root, url, relative_path):
    profile = root / "idb-retry"
    # The same origin and name in a fresh profile have the same flat path.
    path = profile / relative_path
    runner, log = fail_wal_writes(binary, root, path, once=True)
    attempt = """new Promise((resolve, reject) => {
        const request = indexedDB.open('db', 1);
        let created = false;
        request.onupgradeneeded = () => {
            created = true;
            request.result.createObjectStore('os').put('kept', 'key');
        };
        request.onerror = () => resolve(request.error.name);
        request.onsuccess = () => {
            const db = request.result;
            const read = db.transaction('os').objectStore('os').get('key');
            read.onsuccess = () => resolve([created, read.result]);
            read.onerror = () => reject(read.error);
            db.close();
        };
    })"""
    with Browser(runner, profile, root) as b:
        b.navigate(url + "/")
        first = b.evaluate(attempt)
        assert log.read_text().count("ENOSPC") == 1, first
        assert first == "UnknownError", first
        # Inspect a copy so the test cannot checkpoint or recover the file.
        assert path.stat().st_size > 0
        db = sqlite3.connect(shutil.copyfile(path, root / "header.sqlite"))
        try:
            assert db.execute("PRAGMA journal_mode").fetchone() == ("wal",)
            assert db.execute("SELECT COUNT(*) FROM sqlite_schema").fetchone() == (0,)
        finally:
            db.close()
        retry = b.evaluate(attempt)
        assert retry == [True, "kept"], (first, retry)
    with Browser(binary, profile, root) as b:
        b.navigate(url + "/")
        reopened = b.evaluate(attempt)
        assert reopened == [False, "kept"], reopened
    print(json.dumps({"idb_create": first, "retry": retry, "reopen": reopened}), flush=True)


def disk_full(binary, url, root):
    profile = root / "data"
    read = "(async () => (await (await caches.match('/old')).text()))()"
    store = "(async () => {await (await caches.open('test')).put('/old', new Response('old')); return true})()"
    with Browser(binary, profile, root) as b:
        b.navigate(url + "/")
        assert b.evaluate(store)
    path = next(profile.rglob("storage-buckets-v4.cache.sqlite"))
    runner, log = fail_wal_writes(binary, root, path)
    with Browser(runner, profile, root) as b:
        b.navigate(url + "/")
        error = b.evaluate("""(async () => {
            try {
                const c=await caches.open('test');
                await c.put('/old', new Response('x'.repeat(1024*1024)));
                return 'unexpected success';
            } catch (e) {return e.name;}
        })()""")
    failures = log.read_text().count("ENOSPC")
    assert failures > 0 and error != "unexpected success", (failures, error)
    with Browser(binary, profile, root) as b:
        b.navigate(url + "/")
        assert b.evaluate(read) == "old"
        assert b.evaluate(store.replace("Response('old')", "Response('retry')"))
        assert b.evaluate(read) == "retry"
    print(
        json.dumps({"enospc": failures, "put": error, "old_kept": True, "retry": "ok"})
    )


if __name__ == "__main__":
    s, url = server()
    other, second = server()
    try:
        binary = Path(sys.argv[1]).resolve()
        with tempfile.TemporaryDirectory() as tmp:
            run(binary, Path(tmp), url, second)
            disk_full(binary, url, Path(tmp))
    finally:
        s.shutdown()
        other.shutdown()
