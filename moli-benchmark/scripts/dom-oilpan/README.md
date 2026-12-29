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
