# Measure browser storage and queue latency

These Linux probes use Python 3.11+, procfs, a loopback HTTP server and a disposable profile for each workload. The browser runs as a child process. The two fault injection modes additionally need strace with syscall delay support. Keep the output directory and TMPDIR on the filesystem you want to measure.

Build each revision with the same toolchain, environment and package selection. For example, run `cargo build -p moli --locked --release` in each checkout and copy the executables into an empty directory as `main` and `candidate`.

## Paired runs

From this directory, choose a new output directory for each run.

```sh
python3 run.py /path/to/bin /path/to/results --rounds 6 --warmup 1
python3 run.py /path/to/bin /path/to/small --cases hot idb sync_file --versions main candidate
```

The runner accepts one to three binary names and cycles through all execution orders for each workload. With three binaries, use a multiple of six measured rounds. Workload order is shuffled with the recorded seed. Each phase launches a new process. Restore phases reuse their setup phase's profile. Cold refers to process state. The OS page cache is left alone.

- `run.json` records hashes, host information, CPU affinity, input order and seed.
- `raw.jsonl` contains one row per successful phase. Exclude rows with `pair <= 0` for warmup. Pair rows by case and round. A failed assertion or missing result stops a normal run. Use `--smoke` only for diagnosing compatibility.
- `cpu_ms`, `csw`, `peak_kib` and block I/O come from wait4 over the whole process. Live memory comes from smaps_rollup before shutdown. The Service Worker CLI phases report process totals only. Keep page-level timings separate from process totals.
- Throughput and percentiles are for the operation groups in work.js. In the 48-way fanout workload each latency starts at batch submission. For fewer than 100 samples the nearest-rank p99 is the maximum.
- The cases include idle, empty page, local and session storage, cookies, buckets, short cache queries, IndexedDB including restart, cache writes and reads at 32 and 96 MiB, parallel bodies, OPFS including a real worker, mixed bucket deletion, Service Worker restart, ten live tabs and CDP quota queries. Check CPU and I/O pressure alongside timings on shared hosts.

## Focused probes

```sh
python3 profile_cases.py /path/to/bin/main contexts buckets chunks
python3 profile_cases.py /path/to/bin/main chunks --delay-writes
python3 slow.py /path/to/bin/main /path/to/bin/candidate
```

`contexts` samples 1, 10 and 100 partitions, measures creation and disposal, and exercises distinct cache namespaces with up to eight active pages at a time. `buckets` closes 20 pages after opening 32 new names per page. `chunks` holds total payload at 32 MiB while varying chunk size and writer count. It checks lengths and samples content after storage. The delay option holds each pwrite64 return for 200 microseconds.

`slow.py` delays fsync and fdatasync returns by 200 ms. It reports whether a same-page timer, a worker echo and a following CDP command make progress while the corresponding operation is outstanding. It then verifies the final stored state. Tracing overhead makes these diagnostics unsuitable for normal throughput comparisons.

## Storage format transition

Run these checks against the combined storage series. Use the pre-change binary from `22407e1340` for `main`. The two binaries must live in the same directory. All fixtures are created under temporary directories. The scripts use assertions, so leave Python optimization disabled.

```sh
python3 upgrade.py /path/to/bin
python3 recovery.py /path/to/bin/candidate
python3 faults.py /path/to/bin/candidate
python3 scale.py /path/to/bin --rounds 3 > scale.jsonl
python3 scale.py /path/to/bin --rounds 1 --trace > opens.jsonl
```

- `upgrade.py` writes an old profile and opens it twice with the candidate. A local server returns 503 for the first document on both restarts. The installed worker must supply the document. The test verifies both sides of the [upgrade notice](../../../docs/STORAGE_UPGRADE.md), including exact bytes of independently saved files and the inaccessible old OPFS handle.
- `recovery.py` uses exclusive database locks and Linux inotify to verify that cleanup reached the selected backend. It checks the on-disk state after forced exit and normal shutdown, then reopens twice to verify cleanup and data in the replacement bucket. The replay time includes the browser process, the new writes and shutdown.
- `faults.py` damages one file in a copy of a two-origin fixture and checks the scope of the reset. It tests retry after lock and permission failures, then uses strace to return ENOSPC for the test profile's cache WAL. Run as a non-root user for the permission check.
- `scale.py` seeds a real database and a real file, then builds additional matching fixtures while the browser is closed. It times a point open before owner enumeration and 100 verified 4 KiB replacements with up to 10,000 files. Fixture creation is outside the measurement. The trace pass counts distinct SQLite database paths opened before and after enumeration. Keep its timings separate from the untraced runs. Use `--smoke --rounds 1` for a short fixture check.
