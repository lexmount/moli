"""Stop a disposable Moli process at real bucket cleanup boundaries on Linux."""

import ctypes
import json
import os
import select
import sqlite3
import sys
import tempfile
from pathlib import Path

from pipe import Browser, clock, server

PAYLOAD = """
async (value, create) => {
    const b = await navigator.storageBuckets.open('sample');
    const cache = await b.caches.open('cache');
    const open = b.indexedDB.open('db', 1);
    const db = await new Promise((ok,no)=>{
        open.onupgradeneeded = () => open.result.createObjectStore('items');
        open.onsuccess = () => ok(open.result);
        open.onerror = () => no(open.error);
    });
    const tx = (write) => new Promise((ok,no)=>{
        const t = db.transaction('items', 'readwrite');
        const s = t.objectStore('items');
        const request = write ? s.put(value, 0) : s.get(0);
        t.oncomplete = () => ok(request.result);
        t.onabort = () => no(t.error);
    });
    const root = await b.getDirectory();
    const f = await root.getFileHandle('file', {create});
    if (create) {
        if (await cache.match('/key') || (await f.getFile()).size || await tx(false))
            throw Error('reused a previous identity');
        await cache.put('/key',new Response(value));
        await tx(true);
        const w = await f.createWritable(); await w.write(value); await w.close();
    }
    const result = [(await (await cache.match('/key')).text()),await tx(false),
                    await (await f.getFile()).text()];
    db.close();
    if (result.some(x=>x!==value)) throw Error(JSON.stringify(result));
    return result;
}
"""
REPLACE = """(async () => {
    const old = await navigator.storageBuckets.open('sample');
    const error = await navigator.storageBuckets.delete('sample').then(
        () => null, e => String(e));
    if (error) {
        const stale = await old.setExpires(null).then(()=>false,()=>true);
        if (!stale) throw Error('stale handle');
        return {cleanup_error: error};
    }
    const start = performance.now();
    const fresh = await navigator.storageBuckets.open('sample');
    const reopen_ms = performance.now()-start;
    await navigator.storageBuckets.open('unrelated');
    const other_ms = performance.now()-start-reopen_ms;
    const stale = await old.setExpires(null).then(()=>false,()=>true);
    if (!stale || fresh.name!=='sample') throw Error('stale handle');
    return {reopen_ms, other_ms};
})()"""


class Interrupt(Exception):
    pass


def visit(b, value, create):
    return b.evaluate(f"({PAYLOAD})({json.dumps(value)}, {json.dumps(create)})")


def query(path, sql):
    db = sqlite3.connect(path.as_uri() + "?mode=rw", uri=True)
    try:
        return db.execute(sql).fetchall()
    finally:
        db.close()


def watch_access(path):
    # Busy has no timeout. Observe the attempt even when it fails before
    # the JavaScript reply gets back to the controlling process.
    libc = ctypes.CDLL(None, use_errno=True)
    fd = libc.inotify_init1(os.O_CLOEXEC)
    if fd < 0 or libc.inotify_add_watch(fd, os.fsencode(path), 0x20) < 0:
        raise OSError(ctypes.get_errno(), "watch backend access")
    return fd


def run(binary, url, root, backend, interrupt):
    profile = root / "profile"
    with Browser(binary, profile, root) as b:
        b.navigate(url + "/")
        visit(b, "old", True)
    part = profile / "partitions/default"
    catalog = part / "storage-buckets-v4.sqlite"
    cache = part / "storage-buckets-v4.cache.sqlite"
    indexed = next(part.rglob("idb-lite/flat/live/*/*.sqlite"))
    fs = next(part.rglob("catalog.sqlite"))
    old = query(catalog, "SELECT id FROM buckets WHERE name='sample'")[0][0]
    if backend == "indexed":
        # Cold owner clear renames a directory without touching SQLite.
        # Make the trash directory unavailable and observe root recovery.
        namespace = indexed.parents[2]
        trash = namespace / "trash"
        trash.rmdir()
        trash.touch()
        locked = namespace / "format.json"
    else:
        locked = cache if backend == "cache" else fs
        guard = sqlite3.connect(locked.as_uri() + "?mode=rw", uri=True)
        guard.execute("PRAGMA locking_mode=EXCLUSIVE")
        guard.execute("BEGIN EXCLUSIVE")
        guard.execute("SELECT COUNT(*) FROM sqlite_schema").fetchone()
    watch = watch_access(locked)
    out = {"backend": backend, "interrupt": interrupt}
    try:
        with Browser(binary, profile, root) as b:
            b.navigate(url + "/")
            out.update(b.evaluate(REPLACE))
            assert select.select([watch], [], [], 2)[0], locked
            if interrupt:
                raise Interrupt()
    except Interrupt:
        pass  # The Browser context manager killed and waited for its child.
    finally:
        os.close(watch)
        if backend == "indexed":
            trash.unlink()
            trash.mkdir()
        else:
            guard.close()
    out.update(b.out)
    rows = query(catalog, "SELECT id,deleted FROM buckets WHERE name='sample'")
    new = [key for key, deleted in rows if not deleted]
    if "cleanup_error" in out:
        expected = "catalog directory" if backend == "indexed" else "database is locked"
        assert expected in out["cleanup_error"] and not new, out
    else:
        assert len(new) == 1 and new[0] != old
    assert (old, 1) in rows
    assert indexed.exists() == (backend != "opfs")
    cached = query(cache, "SELECT COUNT(*) FROM cache_entries")[0][0]
    assert cached == int(backend == "cache"), cached
    assert query(fs, "SELECT COUNT(*) FROM nodes")[0][0] == 2
    restore = clock()
    if "cleanup_error" in out:
        # When deletion rejected, the name stays reserved. Start recovery
        # and let partition shutdown drain cleanup before claiming it again.
        with Browser(binary, profile, root) as b:
            b.navigate(url + "/")
            b.evaluate("navigator.storageBuckets.keys()")
        assert query(catalog, "SELECT COUNT(*) FROM buckets WHERE deleted=1") == [(0,)]
    with Browser(binary, profile, root) as b:
        b.navigate(url + "/")
        visit(b, "new", True)
    out["replay_ms"] = clock() - restore
    assert query(catalog, "SELECT COUNT(*) FROM buckets WHERE deleted=1") == [(0,)]
    assert not indexed.exists()
    assert query(catalog, "SELECT id FROM buckets WHERE name='sample'")[0][0] != old
    assert query(fs, "SELECT COUNT(*) FROM nodes")[0][0] == 1
    with Browser(binary, profile, root) as b:
        b.navigate(url + "/")
        out["stored"] = visit(b, "new", False)
    return out


if __name__ == "__main__":
    s, url = server()
    try:
        for backend in ("cache", "indexed", "opfs"):
            for interrupt in (True, False):
                with tempfile.TemporaryDirectory() as tmp:
                    print(
                        json.dumps(
                            run(
                                Path(sys.argv[1]).resolve(),
                                url,
                                Path(tmp),
                                backend,
                                interrupt,
                            )
                        ),
                        flush=True,
                    )
    finally:
        s.shutdown()
