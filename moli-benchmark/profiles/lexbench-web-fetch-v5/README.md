# LexBench-Web-Fetch v5.0.0 default Moli profile

Use `moli-benchmark lexbench-web-fetch` for Moli evaluations on the
[public v5.0.0 dataset](https://huggingface.co/datasets/Lexmount/LexBench-Web-Fetch/tree/v5.0.0).
This is the recommended default **Main-content** profile for that command and dataset edition.
Users can replace the options for any complete category with `--category-config`.
It was selected using Moli v1.1.31 in the conservative reliability experiment.
It is benchmark-tuned, not a held-out generalization claim. Live sites and newer
Moli builds can produce different results. Ordinary `moli fetch` defaults remain
owned by the CLI.

[`parameters-by-category.txt`](parameters-by-category.txt) preserves the source
experiment's exact commands and original configuration hashes. The runnable
profile is in `moli_benchmark/lexbench_web_fetch.py`; tests verify that its native
arguments match the source commands. New runs record their own binary and
configuration hashes rather than reusing the source experiment's hashes.

| Task family | Tasks | Completion | Layout | Delay (ms) | Other category options |
| --- | ---: | --- | --- | ---: | --- |
| `web` | 102 | done | mock | 0 | disable CSS and JS |
| `dynamic` | 100 | domstable | realtime, 1920×6000 | 1500 | frames, base |
| `risk_control` | 100 | domstable | realtime, 1920×12000 | 5000 | disable CSS, frames, base |
| `document` | 10 | done | native default | 0 | native output |
| `web_media` | 17 | done | mock | 1500 | frames, base |
| `media_file` | 3 | native default | native default | 0 | native bytes |
| `challenge` | 100 | domcontentloaded | mock | 5000 | disable CSS, frames, base |
| `articles` | 100 | domcontentloaded | mock | 1500 | disable CSS, frames, base |

Classification uses dataset `track` and `task_kind` only: `file` tasks form
`media_file`; other image/video tasks form `web_media`; other tracks retain their
names. There are no hostname, answer, or observed-outcome overrides. Every task
in a family receives the same native arguments. HTML families request HTML;
documents and files retain native output. All commands set `--timeout-ms 45000`,
`--block-private-networks`, and `--log-level info`. Non-file families also set
`--fail-with-body`. HTTP connect and transfer timeout options retain Moli defaults.

## Customize a category

Supply `--category-config /absolute/path/custom.json` to replace complete native
argument lists for selected families. Omitted families keep the recommended
defaults. For example, this changes the articles delay from 1500 to 2500 ms:

```json
{
  "articles": [
    "fetch", "--dump", "html", "--wait-until", "domcontentloaded",
    "--timeout-ms", "45000", "--fail-with-body", "--mock", "--disable-css",
    "--with-frames", "--with-base", "--delay-ms", "2500",
    "--block-private-networks", "--log-level", "info"
  ]
}
```

Use native argument arrays without the executable or URL. Supported options cover
HTML/Markdown output, completion, layout, viewport, resource switches, frames,
base URLs and delays; run `moli fetch --help` for their behavior. Every replacement
must retain `--timeout-ms 45000`, network blocking and info diagnostics. Duplicate,
unknown, positional, and conflicting layout options are rejected. The adapter
must reproduce the resulting arguments for every task in the family, otherwise
preflight fails before any collection. Not every output/wait combination is
supported by the pinned adapter's native file routes.

A custom configuration still applies uniformly to all tasks in each selected
family, uses Main content, the 45-second caller deadline, and at most one failure
retry. Choose and freeze custom parameters before collection. The complete
effective configuration is saved in `category-arguments.json` with its hash and
`parameter_profile: custom` in `plan.json`. Reuse that file as `--category-config`
to reproduce the selection. This distinguishes recommended and custom runs in
their provenance.

## Public setup (macOS)

The original experiment used Webstone commit
`5b1810b8586bbf2691b8d15a7c0d7361f697a5a5` plus the native parameter extension
preserved in [`parameter-support.patch`](parameter-support.patch). The patch
extends Moli native output selection, argument forwarding and diagnostic metadata; Webstone owns
scoring, references, subprocess deadlines and retries. It is required at this
commit; an unpatched adapter is rejected before collection. No report-specific
renderer patches are needed to collect with this profile.

Set `MOLI_CHECKOUT` to this repository's absolute checkout path. Use a fresh
Webstone checkout outside the Moli tree:

```bash
export MOLI_CHECKOUT=/absolute/path/to/moli

git clone https://github.com/lexmount/webstone.git /tmp/webstone-lexbench-v5
cd /tmp/webstone-lexbench-v5
git checkout 5b1810b8586bbf2691b8d15a7c0d7361f697a5a5
git apply "$MOLI_CHECKOUT/moli-benchmark/profiles/lexbench-web-fetch-v5/parameter-support.patch"
uv sync --frozen --extra headless-eval
```

The source native-DNS bridge is macOS-specific. Build it once outside task timing
(the same public-DoH mode as the original experiment):

```bash
uv run --frozen --extra headless-eval python -c \
  'from harness.web_fetch.network_dns import build_native_dns_library; build_native_dns_library("/tmp/lexbench-native-dns.dylib")'
```

Download [`definitions.tar.gz`](https://huggingface.co/datasets/Lexmount/LexBench-Web-Fetch/resolve/31fd629749024d2c44d10c00c45d56146af2a1d6/definitions.tar.gz)
from the original v5.0.0 input commit
`31fd629749024d2c44d10c00c45d56146af2a1d6` and unpack it into an empty
directory. Use this full commit instead of resolving a current branch or tag. Verify the archive SHA-256:
`eb01270f52ab6f2b12210d05e786049a66de0e0eb3be85c93983cd151ebbe93b`.
The archive includes `definitions/evaluation/category-balanced/dataset.json`.
Pass that JSON directly with `--dataset`. Alternatively, pass a release directory
containing `definitions/evaluation/category-balanced/dataset.json`.

The runner requires dataset SHA-256
`15e7ce0b7b9ee3d1a07dd881501d89b82772b340086bd24840b793fcd6280c4a`.
It selects Main content and supplies the two missing `html_page` execution media
declarations for `access-restrictions--stackoverflow-sorted-array-question` and
`dynamic-content--quotes-js-page-2`, matching the source experiment. It does not
change URLs, references, acceptance rules or task membership. The prepared JSON
must hash to `fdaf58dec871ca60ca1d13741eac0c2f60dd41f915d226b01f50da534fd366c3`.
That prepared JSON is also accepted as input. Other dataset editions or exports
are rejected rather than silently adopting a different task population.

## Validate and collect

From the prepared Webstone checkout, run the Moli module in Webstone's Python
environment (the standalone module needs only the standard library). Provide the
actual binary to test; its reported version and SHA-256 are saved. Reproduce the
original profile with Moli v1.1.31, or explicitly compare a newer binary using the
same options.

```bash
export PYTHONPATH="$MOLI_CHECKOUT/moli-benchmark:$PWD/src"
uv run --frozen --extra headless-eval python -m moli_benchmark.lexbench_web_fetch \
  lexbench-web-fetch \
  --dataset /absolute/path/to/definitions/evaluation/category-balanced/dataset.json \
  --moli-bin /absolute/path/to/moli-binary \
  --native-dns-library /tmp/lexbench-native-dns.dylib \
  --output-dir /tmp/moli-lexbench-v5-preflight \
  --prepare-only
```

For collection, repeat with a **new** output directory and omit `--prepare-only`.
When both Python packages are installed in the same environment, the equivalent
entry point is `moli-benchmark lexbench-web-fetch` with the same arguments.
The runner always invokes Webstone with the same Python interpreter used in
preflight, so it cannot accidentally select a different adapter from `PATH`.

Before fetching any task URL it validates the complete population, DNS library,
and every task's native command. It writes a Main-scope dataset, eight provider
configs and `plan.json` with commands, environment, binary, adapter, DNS-library,
and config hashes. An existing output directory is never overwritten.

Collection delegates eight complete category cohorts to `webstone webfetch run
--certified` with `--retrieval-mode native --timeout 45 --max-failure-retries 1 --workers 4`.
Main content and scoring scopes are set in the prepared dataset, as required by
the pinned certifier (which does not accept the generic runner's scope flags). Categories run serially so at
most four calls are in flight. Each physical call has a 45-second caller deadline
and Moli's 45000 ms readiness timeout; a failed task gets at most one additional
call with identical parameters. Webstone uses the final attempt as authoritative,
without best-of selection. All responses are collected anew. The wrapper never
retries a failed cohort process; inspect its saved evidence before starting any
replacement run.

The command collects and scores category runs under `<family>-run`. Continue with
Webstone's `score`, `report`, `check`, `package`, `publish` or `export` owners as
appropriate; report aggregation and publication are separate explicit actions.
This profile does not certify a result or submit measured leaderboard scores by
itself.
