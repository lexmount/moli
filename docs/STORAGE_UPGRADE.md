# Storage changes for existing profiles

**Sites start with an empty CacheStorage, an empty Origin Private File System (OPFS), and no previously named Storage Buckets.** This includes the default cache and the default OPFS directory. An offline application may need to download its assets again. Locally created files may have no other copy. Export important files from the site before upgrading.

This note describes the combined storage changes following `22407e1340`. It applies to the formats on disk, regardless of which version of Moli wrote them.

| Stored data | What happens when you reopen the profile |
| --- | --- |
| Cookies v2 and localStorage v1 | The browser skips individual malformed cookie and localStorage rows when restoring a profile. Explicit imports keep strict validation. A recognized v1 cookie database starts empty. |
| Service Worker registrations v4 | Installed scripts can still intercept the first navigation. Requests that depended on an old cache entry can miss. Sites must register again for the obsolete v3 format. |
| IndexedDB v3 in default storage | Existing names, records, File and Blob bytes remain readable even if the root format hint is missing or truncated. The first open of a damaged schema can report an error and retire that database. A subsequent open can create it again. The site can still upgrade its database. Old internal v1 and v2 databases are discarded. |
| Named Storage Buckets | Each new bucket receives a new identity. Reusing the name cannot attach an old database, cache or file tree. |
| CacheStorage | The v4 bucket catalog and its paired cache database use new paths. Old SQLite and JSON cache entries are ignored. |
| OPFS | Each bucket has a new directory with a SQLite catalog and separate file contents. A file handle saved in IndexedDB before the change cannot read a new file at the same path. |
| Session storage and temporary profiles | Data expires with the session or partition. |

## Disk space and downgrades

Moli ignores the old profile manifest, JSON import directories, previous bucket and cache database paths, and JSON-based OPFS trees. These files can continue to occupy disk space. Old named IndexedDB generations can also remain on disk without a live bucket mapping. The upgrade does not scan the profile to delete them.

Some obsolete formats reuse the current file path. Opening them can discard their contents. An older binary may see stale files and cannot see changes made in the new paths. Keep a separate copy of the closed profile if you need to test a downgrade. Never mix individual SQLite files or journals from different copies.

## Persistence and failure behavior

Ordinary persistent writes use WAL with normal synchronization. Recent transactions can roll back after a power failure, including a deletion or a Service Worker update. The persistent CacheStorage publication for a strict bucket requests full synchronization only for its final transaction. This setting gives no cross-database commit guarantee.

Closing a writable OPFS stream publishes the replacement. For a synchronous access handle, call `flush()` to explicitly request a disk sync and check for errors. Ordinary `close()` releases the handle without that extra sync.

OPFS reads the stored usage when a bucket opens. After an interrupted in-place write, usage can stay stale until the affected file is accessed. A missing content file fails that read and leaves other files in the bucket available. Abandoned staging files and unreferenced contents can occupy disk space until the bucket is explicitly cleared.

Moli may discard an owned SQLite file when SQLite reports corruption while opening it or running cold initialization queries, before publishing a handle. It can try creation once more. It does not scan all pages or replace a live database. There is no backup or data salvage step. For shared files, the reset can affect several sites in that partition. Losing the bucket catalog also loses the mappings to its caches. IndexedDB and OPFS can isolate a broken database name or file tree. A locked database, insufficient permissions or a failed write should surface as a storage error. Retry once the condition clears.
