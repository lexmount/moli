# DOM component and retention probes

Use these opt-in scripts to compare DOM operations in an ordinary Moli
Release build and Chromium over CDP. They run independently of the browser's
choice of DOM storage. Run the commands from `moli-benchmark/` on Linux with
a fresh output directory for each invocation.

## Component timings

```sh
uv run python scripts/dom-oilpan/run.py \
  --moli stock ../target/release/moli --chromium /path/to/chromium \
  --cases fieldBatch fieldSplit --trials 3 --out results/components
uv run python scripts/dom-oilpan/report.py results/components \
  --reference chromium --candidate stock
```

Omit `--cases` to run all groups, or select groups such as
`--groups parser query access`. Each trial starts a fresh browser process
per case and engine. The order rotates across cases and trials. Keep the
processes on the same CPUs when comparing timings.

- `config.json` records the selected cases, sampling settings and hashes.
- `raw.jsonl` records each trial. The runner checks that the operation
  count, unit and checksum agree across engines and trials for each case.
- `components.csv` summarizes per-process medians, including individual
  phases when the case reports them. The report ratio is candidate time
  divided by reference time. Values below one mean the candidate ran faster.

For CPU profiles, rerun the first command with `--profile 20` and a
different output directory. Use `report.py` on that directory to inspect
the most frequently sampled frames. Collect timing results separately.

### Canvas text metrics

```sh
uv run python scripts/dom-oilpan/run.py --groups text_metrics \
  --moli baseline "$MOLI_BASELINE" --moli candidate "$MOLI_CANDIDATE" \
  --chromium "$CHROME" --trials 16 --warmups 4 --samples 8 --out results/text-metrics
```

Run the same probes in a fresh page and in a dedicated worker with an
`OffscreenCanvas`. Cases named `textMetricsWorker*` time the work inside
the worker, excluding startup and message delivery. The page-only profiler
skips worker and one-shot cases.

Each getter case creates and verifies 128 snapshots before timing 524,288
reads. Cases cover direct width, a saved getter, ascent and descent controls,
and, on the page, a getter borrowed across a same-origin iframe. The runner
records setup and warmup times separately. Compare the 128 entries in
`preparation.values` between builds of the same renderer. The timed loops
verify sums within each engine because fonts can differ. The `Measure`
cases include 32,768 calls to `measureText` and read each result. The `Cold`
cases measure the first context, snapshot and read. Individual phases can
fall below the browser clock resolution.

### Web IDL receiver signatures

Run the same operations on the page and in a dedicated worker, alternating
the build order across trials.

```sh
uv run python scripts/dom-oilpan/run.py --groups signatures \
  --moli baseline "$MOLI_BASELINE" --moli candidate "$MOLI_CANDIDATE" \
  --trials 16 --warmups 4 --samples 8 --out results/signatures
```

Each probe creates its receivers before the timer starts. For each of
`webgl` and `webgl2`, the probes time `isContextLost()` (`Call`), `bindBuffer()`
(`Bind`), `getError()` (`Error`), a saved prototype method called with
`isContextLost.call(gl)` (`Borrow`), `getParameter()` for `MAX_TEXTURE_SIZE`
(`Param`), and `blendColor()` (`Blend`). The saved methods come from the
receiver's own WebGL version. For example, `webgl2BindWorker` runs in a
dedicated worker. The runner skips unavailable WebGL versions in Chromium.
Explicitly selecting an unsupported case reports an error.

The WebGL 2 color probes measure `drawingBufferColorSpace` on builds with
and without the WebGL 1 binding. `webgl2ColorDefault` reads the initial
`srgb` value, `webgl2ColorRead` reads a previously assigned `display-p3`,
and `webgl2ColorWrite` alternates between the two. Append `Worker` to
each name to run the same probe in a dedicated worker.

`canvasAlpha` reads
`globalAlpha` from an offscreen 2D context. `eventDispatch` dispatches one
reusable event on a target with no listeners. `paramsIteration` creates a
fresh key iterator for every four calls to `next()`, including the final
call that reports completion.

The other probes rotate through 128 receivers. Compare reads of `Event.type`,
`CSSUnitValue.value` and `CountQueuingStrategy.highWaterMark`, a direct
`DOMPoint.x` read and write, the getter from `DOMPointReadOnly` borrowed
by a `DOMPoint`, and `URLSearchParams.has()`. Each loop does 262,144
operations. Writes also check the final value of every point. Cases ending
in `Worker` exclude startup and message delivery.

## Turn boundaries and detached trees

```sh
uv run python scripts/dom-oilpan/turns.py \
  --moli stock ../target/release/moli --chromium /path/to/chromium \
  --trials 3 --batches 80 --out results/turns
uv run python scripts/probe-detached-subtrees.py ../target/release/moli \
  --cases dense sparse --layouts lazy realtime --trials 1 --batches 2
uv run python scripts/probe-dom-oilpan.py ../target/release/moli \
  --cases original worlds --trials 1 --batches 2 --jobs 2 --rows 40 \
  --jsonl results/trees.jsonl
```

The turns probe sends one in-memory batch per `Runtime.evaluate`.
The CDP round trip includes the client and transport. These measurements
cover local DOM work and exclude network requests.

The other two probes measure process memory and wrapper reachability.
Their explicit collections run after each workload. A weak reference
samples a wrapper and cannot measure the total number of native nodes.
Only use `--require-collected` with a build expected to reclaim the
unowned wrappers. Losing a held owner always fails the check.

## Reachability after releasing Field roots

```sh
for variant in plain img loaded svg custom shadow template describe snapshot mixed; do
  uv run python scripts/dom-oilpan/retention.py \
    --moli stock ../target/release/moli --case "$variant" --native-stats \
    --batches 2 --trials 1 --require-collected --out "results/retention-$variant"
done
```

Each case runs with and without a retained array of roots. Held trees must
survive the first collection. After the array is cleared, four more requests
give the engine time to retire the nodes. Compare `wrappers_remaining` in
`retention.csv` with the final `live` count in `native.csv`. The optional
`--require-collected` checks wrapper reachability on every trial.

The image cases cover a missing source and a completed 1×1 PNG load.
The custom element is undefined. The protocol cases describe each root
and release the object group, or capture the attached trees in a snapshot.
The mixed case waits for the PNG in each tree, which also contains an SVG,
then snapshots the batch. Use `--case mixed --batches 25` to replace 100
trees in one page.
The script detaches these trees before measuring collection.
