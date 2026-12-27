# Active-page DOM references and detached trees

This experiment starts at `3a881187cc` on `experiment/dom-oilpan-access`.
It measures two separate costs. The first is resolving a native ID again
after the caller already has the node. The second is keeping temporary
construction roots or collection registrations alive across script turns.

## What is borrowed

* Tree walks follow the existing traced parent, sibling, child and document
  links. A canonical receiver can supply the initial node, and an existing
  related wrapper can be returned in the same live realm. Parser splices
  resolve their endpoints before editing the links.
* Stylo queries carry the position through matching. Insertions, resource
  checks and shadow-tree scans walk borrowed nodes. A callback that can
  mutate the tree ends the borrow. Its pending work retains stable IDs.
* Live collections trace their source. Cached views also have a reverse edge
  for identity and JS properties. Static lists retain the original members,
  including those never read by JS. Each world can give up its own views.
* Before releasing construction pins at turn exit, the host publishes roots
  held by ranges, pending events and other native owners. A subsequent
  collection can clear the weak index. Host maintenance retires cleared
  slots and cache entries.

The reference design is Blink's [tree links](https://github.com/chromium/chromium/blob/323674b1beebc19c6e6045fda32be9757b135c3e/third_party/blink/renderer/core/dom/node.h),
[wrapper ownership](https://github.com/chromium/chromium/blob/323674b1beebc19c6e6045fda32be9757b135c3e/third_party/blink/renderer/platform/bindings/script_wrappable.h)
and [per-node list cache](https://github.com/chromium/chromium/blob/323674b1beebc19c6e6045fda32be9757b135c3e/third_party/blink/renderer/core/dom/node_lists_node_data.h).
Moli still assigns a native slot ID to every node. Blink's
[on-demand IDs](https://github.com/chromium/chromium/blob/323674b1beebc19c6e6045fda32be9757b135c3e/third_party/blink/renderer/core/dom/dom_node_ids.cc)
serve a narrower purpose. The parser stack, native mutation interfaces and
snapshots still use IDs. Some custom element, shadow, template, resource
and foreign-document owners still retain nodes conservatively.

## Repeating the ownership check

Build each revision in its own checkout. These are the release settings
used for the comparison.

```sh
cargo --config 'profile.release.package.moli-renderer-v8.codegen-units=24' \
      --config 'profile.release.package.moli-protocol.codegen-units=16' \
      build --locked --release -p moli
```

Run the new probe from `moli-benchmark` on Linux. Each case launches a fresh
process. The candidate-only command exits unsuccessfully on a retained probe
or an incorrect result.

```sh
uv run python scripts/probe-dom-oilpan.py /path/to/old/moli ../target/release/moli \
  --trials 3 --jsonl results/dom-comparison.jsonl
uv run python scripts/probe-dom-oilpan.py ../target/release/moli --require-collected
```

Each batch builds four detached trees of 400 rows, verifies every key and
value, and saves one weak reference per tree. The five variants change the
leading element, row element and method of reading the second cell. The
probe records natural retention after 80 batches, ends the JS job that read
the weak references, then requests two collections. A cleared sample alone
cannot prove that every native object was reclaimed. The Rust lifetime tests
also check native slot retirement, list contents and object identity.

The worlds case keeps a live collection in each of two active contexts.
An unrelated tree must disappear even while the contexts are active. The
main context also observes a property on the isolated tree while only the
isolated context holds it. Releasing each collection must release the
corresponding objects independently.

JSONL batch times include a CDP round trip. Probe throughput also includes
memory sampling. Use the separate Field run for end-to-end throughput.
Anonymous PSS changes in this probe are relative to the initial sample of
one process. Round-end PSS in Field includes the browser processes and
shared memory attributed to them.

## Reachability observations

One release process per case, 320 sampled trees per process, two requested
collections. The Chromium comparison used the same JS in headless Chromium
158.0.8127.0. Each cell gives the live count at the end of the workload and
then after collection. Natural GC scheduling varies across runs.

| Workload | C at 3a881187cc | Updated C | Chromium |
| --- | ---: | ---: | ---: |
| section, span, lastElementChild | 68 → 0 | 20 → 0 | 60 → 0 |
| li only | 320 → 320 | 12 → 0 | 20 → 0 |
| output only | 320 → 320 | 8 → 0 | 24 → 0 |
| children[1] only | 320 → 320 | 16 → 0 | 0 → 0 |
| All three changes | 320 → 320 | 4 → 0 | 16 → 0 |

For the last case the old process ended 272.2 MiB above its initial anonymous
PSS and stayed 258.1 MiB above it after collection. The updated process
ended 100.3 MiB above its initial sample and retained 10.1 MiB after
collection. In the two-world test the old build kept four sampled objects
in each world throughout. Updated C and Chromium both went from (4, 4) to
(0, 4) to (0, 0). The property on the other world's tree remained observable
until its last owner released it.

## Index lookups

A separate instrumented release counted calls to `Arena::lookup` between
two explicit collections in a fresh process. Counts include setup. The
empty control made 97 calls in each version. The updated total includes
both reads of a temporary strong slot and synchronized weak-slot reads.
Only the latter appear in the final column. Timings use uninstrumented
executables.

| Workload | Old calls | Updated calls | Reduction | Updated weak reads |
| --- | ---: | ---: | ---: | ---: |
| One Field batch | 548,584 | 102,201 | 81.4% | 13,028 |
| innerHTML | 5,385,846 | 1,002,329 | 81.4% | 99,291 |
| Sibling walk | 1,040,303 | 19,771 | 98.1% | 2,519 |
| Query and cell reads | 1,532,230 | 150,738 | 90.2% | 54,158 |
| Whole-tree textContent | 629,935 | 19,771 | 96.9% | 2,519 |
| Reparent existing nodes | 1,810,295 | 622,963 | 65.6% | 40,919 |

The single Field batch followed 280,404 borrowed links in the updated build
and 171,414 in the old one. Index calls count operations, so the percentage
saved does not predict throughput. Parsing, wrapper creation, JS callbacks,
write barriers and background marking all contribute to elapsed time.

## Field before component profiling

Here "Updated C" means `3a39160313`. The Rust comparison combines the
older renderer from `3737e67ec2` with the updated DOM, parser, selector
and fragment integration. It isolates some storage costs but is a different
build from that historical commit.

| Release | Jobs/s | Batch P95, ms | DOM, ms | Fifth round PSS, MiB |
| --- | ---: | ---: | ---: | ---: |
| C at 3a881187cc | 105.08 | 48.21 | 240.55 | 538.3 |
| Updated C | 154.77 | 32.55 | 169.39 | 334.3 |
| Rust comparison | 159.09 | 31.23 | 152.44 | 412.1 |
| Chromium 158.0.8127.0 | 554.82 | 16.42 | 25.88 | — |

The separate Field harness (`browser-benchmark`, revision `8bdfc9f1078e`)
ran with Node 22.23.5 on a Ryzen 9 9955HX under Linux. Each cell is the
median from five launches, with 5 rounds × 16 batches × 4 jobs, 100 checks
and four frames per launch. The harness's DOM metric covers a different
task from the individual batch replay. Processor affinity was
`2,4,6,8,10,12,14`. Runs required 91% host idle before launch and were
retried below 88% idle during the workload. PSS is from three additional
launches, sampled immediately after each round's last validated batch.
Unforced GC timing causes considerable process-to-process variation.

## Component profiling

Run the component programs from `moli-benchmark`. Provide an executable
for each Moli build. The Chromium argument uses its own browser process
over the same CDP transport. Use a different output directory per run.

```sh
uv run python scripts/dom-oilpan/run.py \
  --moli ref /path/to/previous/moli --moli candidate ../target/release/moli \
  --chromium /path/to/chromium --out results/components --trials 3
uv run python scripts/dom-oilpan/report.py results/components
uv run python scripts/dom-oilpan/report.py results/components --reference ref
uv run python scripts/dom-oilpan/turns.py \
  --moli candidate ../target/release/moli --chromium /path/to/chromium \
  --out results/turns --trials 3 --batches 80
uv run python scripts/dom-oilpan/run.py \
  --moli candidate ../target/release/moli --chromium /path/to/chromium \
  --cases fieldBatch fieldSplit --profile 48 --trials 1 --out results/profiles
uv run python scripts/dom-oilpan/report.py results/profiles
```

The 61 cases cover six groups.

* `field` runs the four-job replay and a separate instrumented version.
  The latter splits parsing, prefix check, row query, conversion to an
  array, first reads, cached reads and verification. `queryAndMaterialize`
  and `throughColdReads` take differences **within each sample**. The
  second read and extra validation are absent from `fieldBatch`.
* `parser` compares JS creation, cloning, contextual fragments, markup
  shapes, replacement in detached and connected containers, and JS
  insertion individually or through a document fragment.
* `query` measures early exits, scans, snapshots, iteration, lazy view
  creation, indexed reads and invalidation. The two snapshot probes
  keep the same tree size but change the number of matches from 1,000
  to 1,001. Below or at 1,000 Moli currently builds indexed JS values
  eagerly. Read `queryAndFirst` as well as `second` to see where the
  cost moved. `staticIndex` repeatedly reads a fully prepared list.
* `access` includes a plain JS control, tree links, leaf and subtree
  text, attribute hits and writes, reparenting with and without mutation
  records and event dispatch with and without an installed listener.
* `shape` moves a closing tag across 400 rows, keeping all 2,001 nodes
  and the source length unchanged. Compare 401 top-level roots with one
  in a contextual fragment, an innerHTML assignment and a separate
  insertion of a prepared fragment. Only the insertion test excludes the
  cost of parsing. Keep a Range on an unrelated div for all three pairs.
  The two NoRange cases repeat the innerHTML assignments without creating
  a Range anywhere in the page. Each sample processes four trees.
* `index` requests one, six or sixteen absent names on a 3,000-row tree,
  repeats the queries and builds another tree. Each case runs once in a
  fresh process per trial. Repeating a cold query during warmup would
  measure an existing index instead.

A launch runs one case. For repeatable cases the defaults are two warmups
and seven timed samples in one JS call. Small, repeatable cases increase
their loop count up to 32 to reduce clock quantization. Per-sample setup
runs outside the timer. The CSV contains medians of process medians and
their range. All engines must agree on the unit, count and checksum.
A zero duration means the clock did not advance between the two reads.
Short stages near one tick are unsuitable for speedup estimates.
`report.py` prints candidate time divided by reference time. The config
file records executable and workload hashes. Browser.getVersion reflects
the configured browser profile and cannot identify the Moli executable.

`turns.py` instead requests one batch per Runtime.evaluate. It separately
reports an empty request, time inside JS, total round trip and two explicit
collections at the end. The difference between wall and JS times includes
transport and scheduling. Neither replay measures Field's other page tasks.

A profile launch samples V8 at a requested 250 µs interval in a separate
process. It includes setup in the profiled loop. The report counts the
sampled leaf frame names and includes idle and GC samples. V8 can charge
native work to the calling JS frame. For native attribution, use a
symbolized renderer profile of the same operation. Exclude instrumented
builds and profiling runs from the timing results.
