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
uv run python scripts/dom-oilpan/retention.py \
  --moli candidate ../target/release/moli --chromium /path/to/chromium \
  --out results/retention --trials 5 --batches 8 32 80
uv run python scripts/dom-oilpan/retention.py \
  --moli candidate ../target/release/moli --native-stats \
  --out results/maintenance --trials 3 --batches 8 32 80
uv run python scripts/dom-oilpan/run.py \
  --moli candidate ../target/release/moli --chromium /path/to/chromium \
  --cases fieldBatch fieldSplit --profile 48 --trials 1 --out results/profiles
uv run python scripts/dom-oilpan/report.py results/profiles
```

The 285 cases cover seventeen groups. Select a subset with `--groups` or `--cases`.

* `field` runs the four-job replay and a separate instrumented version.
  The latter splits parsing, prefix check, row query, conversion to an
  array, first reads, cached reads and verification. `queryAndMaterialize`
  and `throughColdReads` take differences **within each sample**. The
  second read and extra validation are absent from `fieldBatch`.
* `documents` contrasts direct reads with calling the corresponding
  Document getter. Factory documents also exercise doctype access and
  alternating body replacements. Each read checks object identity.
  Cases ending in `WithFactory` repeat primary reads while another
  document is alive. The other primary controls never construct it.
* `views_hot` compares first and repeated live view reads, with one or
  both child lists, extra named queries and getters borrowed from an iframe.
  It also covers indexed search and reads interleaved with tree edits.
* `views_cursor` times long-list access in forward, reverse, fixed and
  pseudorandom order. The same workload rotates across two or eight lists.
  Expected members are held before timing to isolate traversal costs.
* `parser` compares JS creation, cloning, contextual fragments, markup
  shapes, replacement in detached and connected containers, and JS
  insertion individually or through a document fragment.
* `query` measures early exits, scans, snapshots, iteration, lazy view
  creation, indexed reads and invalidation. The two snapshot probes
  keep the same tree size but change the number of matches from 1,000
  to 1,001. This crosses the eager wrapper limit in older builds.
  Traced snapshots can defer wrapping at either size. Compare
  `queryAndFirst` and `second` to see where the cost moved.
  `staticIndex` repeatedly reads a fully prepared list.
* `list_access` compares a JS array, a static NodeList and a live
  HTMLCollection with the same 400 elements. It times membership checks,
  indexed reads, `item()`, `Array.from` and generic `indexOf`. Search
  costs are per position examined, including misses. Separate cases
  cover overridden lengths, inherited indices and a removed subtree.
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
* `wrappers` compares first access with a JS reference already held.
  Each sample uses twelve fresh 400-row trees. Move the query, collection
  getter or length check into setup to see how much work remains in the
  timed read. A browser can materialize list items before the first read.
* `strings` varies UTF-16 length and content across ASCII, Latin-1, CJK
  and non-BMP text. It checks a rotating code unit on each read. Controls
  include a plain JS property, Text.data and textContent on a parent.
* `events` compares construction and dispatch on standalone EventTargets
  and detached DOM nodes. It varies depth, event reuse, listener type,
  capture and bubbling. Phase order is checked before timing.
* `transfer` moves 3,200 rows per sample, in fragments of 50, 400, 1,600
  or 3,200 siblings. Each row has one text node. Compare no Range, one
  unrelated Range and a Range on the first text node of each source.
  Preparation is untimed. The timed operation checks the transfer and
  any affected boundary points.
* `paths` separates literal HTML, attributes, qualified names, sparse
  children and alternating indexes. Snapshot setup varies how many JS
  wrappers exist before the query. It keeps the number of matching
  elements fixed within each comparison.
* `bindings` compares global, explicit Window and local document reads,
  creation overloads, first and cached list reads, and related tree moves.
  The observer case checks record count, removed nodes and added nodes.
  Ordinary moves must disconnect and reconnect custom elements. An atomic
  move must deliver only the move callback. Some older builds fail these
  checks and cannot be assigned timings for the affected operations.
* `structure` varies nesting, sibling count, live namespace indexes and
  presence in the document. Depth 256 and 257 straddle the literal parser's
  limit. Static lists retain items after removal. Indexed access and
  `item()` read alternating endpoints at five sizes, including 1,000 and
  1,001 matches. The per-case setup runs before the timer.

Compare a global property with an equivalent local access before assigning
a cost to node creation. V8 can eliminate repeated loads of a cached value
from an invariant loop. Use `createWithGlobal` and `createWithLocal` to
measure the impact on a loop that also makes new objects.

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

`retention.py` runs the four-job batch in separate script turns. In
`drop` mode it discards the roots immediately. In `hold` mode it holds
all roots across the first explicit collection, checks their child counts,
then releases them. Both modes record five individual
`HeapProfiler.collectGarbage` round trips. The last four expose delayed
maintenance. These requests include protocol costs and synchronous work.
Measure natural pauses separately. The raw JSONL includes the held root
count for each trial.

Run the `--native-stats` variant separately with a Moli build that emits
`DOM_GC` and `DOM_ALLOC`. It enables `MOLI_DOM_GC_STATS` for the
benchmark process and checks that the live and retired counts sum to
the total allocation count. In `native.csv`, `pre_us` covers delayed
retirement and root publication, `dispatch_us` times inspector dispatch
and `post_us` includes the second retirement pass. The inspector may
finish asynchronously. Compare these fields with the full round trip in
`wall_ms`. The three intervals only cover work inside the host callback.

On builds with `DOM_INDEX`, compare `allocated` (physical allocations)
with `id_high_water` (the end of the issued ID space, including imported
holes). `late_issued` counts IDs first requested after creation.
`slot_bytes` and `node_bytes` measure one index slot and the Rust heap
record. They exclude page headers, separate allocations and GC overhead.
These columns stay blank for older builds. Compare deltas within each
process and use the live count and page count to verify reclamation.

Scheduled maintenance can occur between CDP requests. Builds that emit
`DOM_MAINTENANCE_GC` and `DOM_MAINTENANCE_ALLOC` record those pairs in
`maintenance.csv` when present. The `after_request` column counts preceding
explicit GC records in the same trial, with zero for work before the first
record. Only the five explicit pairs have CDP wall times. The parser checks
pairing, order and allocation totals for both kinds of work, and rejects
untagged extra collections from older builds to avoid misattribution.

A profile launch samples V8 at a requested 250 µs interval in a separate
process. It includes setup in the profiled loop. The report counts the
sampled leaf frame names and includes idle and GC samples. V8 can charge
native work to the calling JS frame. For native attribution, use a
symbolized renderer profile of the same operation. Exclude instrumented
builds and profiling runs from the timing results.

## Results after component profiling

The following run compares Rust sources at `f99d8760f2` with the previous
reference version `3a39160313` and the original cppgc version `3a881187cc`.
The release binaries were built from the measured source trees before
splitting the commits. To repeat the build from the workspace root, use

```sh
cargo --config 'profile.release.package.moli-renderer-v8.codegen-units=24' \
  --config 'profile.release.package.moli-protocol.codegen-units=16' \
  build --locked --release -p moli
```

### Field and component times

| Build | Jobs/s | Batch P95, ms | DOM, ms |
| --- | ---: | ---: | ---: |
| Original C | 104.08 | 46.37 | 238.80 |
| Previous C | 156.65 | 32.09 | 163.05 |
| Current C | 182.31 | 27.34 | 140.77 |
| Rust storage comparison | 159.01 | 32.98 | 153.34 |
| Chromium | 586.42 | 15.48 | 24.71 |

These are fresh five-launch medians using the Field setup above. The
previous reference version was rerun alongside the candidate. The
component cases below ran in separate processes with the default
three-launch configuration. A ratio above one means Moli took longer.

| Operation, ns per unit | Previous | Current | Chromium | Current / Chromium |
| --- | ---: | ---: | ---: | ---: |
| createElement | 3,051.76 | 2,539.06 | 77.31 | 32.84× |
| innerNested | 912.5 | 800 | 71.88 | 11.13× |
| queryAllRows | 150,000 | 70,000 | 3,437.5 | 20.36× |
| childrenGetter | 260.42 | 119.79 | 15.62 | 7.67× |
| childrenIndex | 281.25 | 86.81 | 16.2 | 5.36× |
| nodeType | 193.28 | 115.97 | 5.42 | 21.38× |
| nextSibling | 282.8 | 209.55 | 8.54 | 24.52× |
| leafTextContent | 357.06 | 250.24 | 20.34 | 12.30× |
| getAttributeHit | 457.76 | 344.85 | 23.4 | 14.74× |
| setAttributeChange | 3,271.48 | 2,929.69 | 75.46 | 38.82× |
| reparent | 4,638.67 | 3,857.42 | 81.38 | 47.40× |
| dispatchEvent | 4,833.98 | 4,541.02 | 83.01 | 54.71× |

For four 400-row trees the unsplit replay took 16.9 ms in the previous
version, 14.3 ms in the current one and 2.8 ms in Chromium. In the
separate split replay, building the trees took 6.8 vs 1.8 ms and
first reads of both columns took 5.3 vs 0.7 ms. Querying and converting
the lists to arrays took 1.3 vs 0.1 ms. These are phase medians from a
different run. The biggest absolute gaps were creation and first reads.

After 80 separate CDP batches the two forced collections together took
104.34 ms in the current build and 10.08 ms in Chromium. These include
protocol and synchronous maintenance and were measured outside the
batch timer. Natural collection pauses require a separate measurement.

### First access, text, events and regressions

The two component runs used identical executable hashes, CPU sets and
sampling settings. Across 120 cases and 1,080 independent launches the
candidate median was lower in 105 cases, equal in five and higher in ten.
These counts include controls and overlapping operations. Compare Field
separately to assess aggregate throughput.

| Operation | Previous ns | Current ns | Chromium ns | Current lookups per unit |
| --- | ---: | ---: | ---: | ---: |
| Query and read a fresh row | 1,250.0 | 895.8 | 62.5 | 2.005 |
| Query and read a held row | 479.2 | 333.3 | 41.7 | 0.005 |
| First children[1] | 2,291.7 | 2,062.5 | 270.8 | 3 |
| Held child, existing collection and length | 312.5 | 104.2 | 20.8 | 0 |
| Text node, 7 ASCII units | 354.0 | 256.3 | 24.4 | 0 |
| Event path of depth 32, no listeners | 7,421.9 | 7,031.3 | 390.6 | 172 |

For the ten higher medians we repeated both Moli builds eight times,
with eleven timed samples and a 10 ms target for repeatable operations.
Static iteration rose 11.2%, whole-tree textContent 6.8% and the long
CJK test 7.3%. Both snapshot conversions rose from 0.5 to 0.6 ms.
To check timer granularity, we increased the number of 400-row
snapshots from 12 to 48 in `wrappers.js`. Five launches reproduced
2.0 vs 2.4 ms for both variants. Three standalone EventTarget cases
had overlapping ranges. The nested fragment and same-attribute write
had lower medians on retest.

A separate five-launch cold index test showed the first 16 absent name
queries rising from 0.1 to 0.5 ms. Including repeated queries and the next
tree build, time changed from 14.1 to 13.5 ms. Compare first-use and
subsequent costs together when changing the index policy.

### Native samples and collection boundaries

We recorded 15 Linux perf profiles on Moli processes separately from the
timings. We requested 997 Hz, user-mode cycles and DWARF call chains with
8,192-byte stacks. The percentages below weight samples by period within
a thread group. A single stack can appear in several categories.

* The Field replay produced 1,623 render-thread samples. Stacks including
  html5ever or DocumentSink accounted for 23.7% of sampled cycles,
  PartitionRoot for 19.1%, wrapper construction or access for 12.3% and
  Arena::lookup for 0.44%. On V8 workers, 51.0% included cppgc frames.
* In the dedicated nodeType replay, 68.4% included a receiver, interface,
  context or bridge resolution frame. In the short text replay 57.8%
  included PartitionRoot. These operations had zero incremental lookups.
* A short capture of two requested collections after an 80-batch replay
  had 142 render-thread samples. Graph::reap occurred on 81.3% of
  sampled cycles. This is an inclusive estimate for this workload only.

A separate five-launch test held 320 roots across the first collection
then released them. The table gives medians in milliseconds per request.

| Engine | Held | First after release | Second | Third | Fourth |
| --- | ---: | ---: | ---: | ---: | ---: |
| Current | 296.86 | 110.54 | 86.70 | 2.09 | 1.54 |
| Chromium | 208.57 | 29.85 | 2.16 | 1.75 | 1.45 |

The separate three-launch native counter run attributed 640,960
retirements to the second request after release. Median maintenance
before inspector dispatch took 73.67 ms. The live count fell to five
nodes in one block. The native storage length remained 641,285 because
allocation IDs still advance for every node. Live objects, index length
and resident bytes measure different things.

### What the counter builds found

A separate diagnostic build counted calls to `Arena::lookup` on the
same operations. The original four-job replay went from 548,584 calls
in the original version to 102,201 and then 44,377. Of the last 44,377
calls, 44,171 used a temporary strong pin and 206 used a weak slot,
including 97 in an empty control. A new document edge could use the
staging document directly for 8,008 nodes.

A fragment parse keeps its document and the latest occupants of 16
stack slots inside a synchronous scope. Newly allocated nodes enter
those slots before the first append. The fallback resolves an older
node through the owner. Parsing ends the scope before upgrades or
other script entry. The general parser handles still contain IDs.

The following breakdown uses debugger breakpoints at the out-of-line
lookup entry on a single 400-row tree. It excludes application startup.
Each row covers the whole phase, including first-time wrapper creation.

| Phase | Previous | Current |
| --- | ---: | ---: |
| Create the container and set innerHTML | 18,107 | 7,049 |
| Subset of build below try_append | 4,004 | 171 |
| First querySelectorAll for 400 rows | 1,602 | 802 |
| First read of the left column | 1,600 | 800 |
| First read via children of the right column | 2,400 | 1,200 |
| Read both columns again | 1,200 | 0 |

A separate repeated query on a tree with existing wrappers dropped
from 802 to 2 incremental lookups per query. The main-world cache checks
the context and the owner document. Cross-world wrappers, paired
documents and missing entries take the general path. A cached children
read dropped from one Rust allocation to zero in a 24-read probe.

Three costs remain visible even after eliminating many index calls.

* `nodeType` has no incremental arena lookup. Sampling still shows V8
  template checks, context access, receiver validation and bridge
  handle resolution.
* Reading a text node holding `sku-100` still led to one Rust allocation
  followed by one reallocation per read for the UTF-16 buffer. The same
  result held for its parent element.
* Moving a span between two detached parents still took 33 incremental
  arena lookups and 21 Rust allocation calls per move. Dispatching a
  reused Event without a listener took 12 lookups, including four in
  execution-context resolution and five in propagation path construction.

The allocation probe counted the render thread's Rust allocation,
zeroed allocation and reallocation entries between two markers.
The empty marker interval had no allocations. V8, cppgc and other
native allocations are outside those counts.

### Live Ranges and fragment shape

An unrelated live Range exposed a quadratic walk. Each child transferred
out of a fragment previously walked its old preceding siblings to compute
an index. The previous sibling was also an invalid boundary anchor once
it had moved to the destination. A complete fragment now drains from
the front, so each removal has index zero and no preceding sibling.
Insertions use the existing child-before anchor to recover offsets.

For a prepared fragment with one empty list and 3,200 sibling rows,
tree-edge reads during insertion fell from 5,512,065 to 380,858. The
source and destination boundary checks matched Chromium in 30 cases
covering append, insert and replace on connected and detached targets.
Ordinary Field does not create this Range.

In an isolated timing of the same 3,200-row insertion, the median
went from 31.00 ms before this group of changes to 4.80 ms afterwards.
Chromium took 0.30 ms. Each sample transferred one prepared fragment.
The measurement used three launches and the `insertFlat` case with
`rows = 3200` and `batches = 1` in `shape.js`. This comparison
also includes the traversal and connectivity changes in that group.
