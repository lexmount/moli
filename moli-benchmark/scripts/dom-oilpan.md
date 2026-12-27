# DOM ownership and collection checks

Build the CLI from the repository root with `cargo build --locked --release -p moli`.
Run the probes below from `moli-benchmark/` on Linux. Each browser process
starts with a fresh page. Use a new output directory for each comparison.

## Wrapper reachability

```sh
uv run python scripts/probe-dom-oilpan.py ../target/release/moli \
  --require-collected --jsonl results/oilpan.jsonl
```

Each of the five tree cases builds four detached 400-row trees per batch
for 80 batches. Each case checks row contents and keeps one weak reference
per tree. The final two explicit collections run after the job that read
those references has ended. To compare with an older build that retains
wrappers, supply both binaries and omit `--require-collected`.

The `worlds` case holds one live collection in each of two contexts, then
releases them separately. The other collection must retain its owner, object
identity and JS properties while unrelated trees are collected.

## Native node lifetime

```sh
uv run python scripts/dom-oilpan/retention.py \
  --moli candidate ../target/release/moli --native-stats \
  --batches 8 32 80 --trials 3 --out results/retention
```

The retention probe runs two modes in separate processes. In `drop` the
page releases each batch immediately. In `hold` it keeps every container
through the first collection, checks its children, then clears the roots.
Four further requests expose delayed retirement. Compare the live node
count at the first request with the count after release and with `drop`.

- `retention.csv` reports median wall time per explicit request, including
  CDP and native maintenance. Use uninstrumented runs for timings.
- `native.csv` records five explicit requests per process. The probe enables
  `MOLI_DOM_GC_STATS` for Moli with `--native-stats`. Use this flag only
  with binaries that emit the counters.
- `maintenance.csv` keeps scheduled collections separate. `after_request`
  counts the explicit requests already observed in the same process.
- `raw.jsonl` and `config.json` preserve the trial data and build hashes.

A cleared wrapper samples JS reachability. The native counters independently
check the [traced graph](../../moli-renderer-v8/src/native_bridge/identity/oilpan.rs).
At each sample, `live + retired` must equal `allocated`. A fragment can contain
[unnumbered descendants](../../moli-renderer-v8/src/native_bridge/identity/oilpan/unissued.rs),
so `id_high_water` can be lower than `allocated`. Moving or exposing a node
can issue an ID later. Look at `late_issued` alongside `id_high_water`.
Blank index fields indicate a build that did not emit those counters.

For changes to reachability, also run the
[DOM lifetime tests](../../moli-renderer-v8/src/script_vm/tests/dom_lifetime)
from the repository root with
`cargo nextest run -p moli-renderer-v8 -E 'test(dom_lifetime)'`.
They cover unread list members, cross-document adoption, isolated contexts,
observer delivery and cleanup after the final owner disappears.

Use the [component probes](dom-oilpan/README.md) to time individual operations,
and [blood-bench](../README.md#blood-bench) for end-to-end throughput.
