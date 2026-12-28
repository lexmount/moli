<p align="center">
  <picture>
    <source
      media="(prefers-color-scheme: dark)"
      srcset="assets/moli-browser-banner-dark.jpg"
    />
    <source
      media="(prefers-color-scheme: light)"
      srcset="assets/moli-browser-banner.jpg"
    />
    <img
      src="assets/moli-browser-banner.jpg"
      alt="Moli Browser — Structure first. Pixels on demand. Open source browser for AI agents."
      width="1086"
    />
  </picture>
</p>

<h1 align="center">Moli</h1>

<p align="center">
  <strong>English</strong> |
  <a href="docs/README.zh-CN.md">简体中文</a> |
  <a href="docs/README.ja.md">日本語</a> |
  <a href="docs/README.de.md">Deutsch</a> |
  <a href="docs/README.fr.md">Français</a> |
  <a href="docs/README.es.md">Español</a> |
  <a href="docs/README.ko.md">한국어</a> |
  <a href="docs/README.ar.md">العربية</a>
</p>

<p align="center">
  <a href="https://discord.gg/4eXGtdWWnq">
    <img src="https://img.shields.io/badge/Discord-Join%20Community-5865F2?style=for-the-badge&amp;logo=discord&amp;logoColor=white" alt="Join us on Discord" height="32" />
  </a>
  <a href="assets/moli-feedback-wechat-group.png">
    <img src="https://img.shields.io/badge/WeChat-Join%20Community-078442?style=for-the-badge&amp;logo=wechat&amp;logoColor=white" alt="Join the WeChat group (QR code)" height="32" />
  </a>
</p>

<p align="center">
  <a href="https://www.producthunt.com/products/lexmount-browser?launch=moli-by-lexmount" target="_blank" rel="noopener noreferrer">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="https://api.producthunt.com/widgets/embed-image/v1/top-post-badge.svg?post_id=moli-by-lexmount&amp;period=daily&amp;theme=dark" />
      <img src="https://api.producthunt.com/widgets/embed-image/v1/top-post-badge.svg?post_id=moli-by-lexmount&amp;period=daily&amp;theme=light" alt="Moli by Lexmount - #1 Product of the Day | Product Hunt" width="250" height="54" />
    </picture>
  </a>
  <a href="https://trendshift.io/repositories/128243?utm_source=trendshift-badge&amp;utm_medium=badge&amp;utm_campaign=badge-trendshift-128243" target="_blank" rel="noopener noreferrer">
    <img src="https://trendshift.io/api/badge/trendshift/repositories/128243/daily" alt="lexmount%2Fmoli | Trendshift" width="250" height="55" />
  </a>
  <a href="https://trendshift.io/repositories/128243?utm_source=trendshift-badge&amp;utm_medium=badge&amp;utm_campaign=badge-trendshift-128243" target="_blank" rel="noopener noreferrer">
    <img src="https://trendshift.io/api/badge/trendshift/repositories/128243/weekly?language=Rust" alt="lexmount%2Fmoli | Trendshift" width="250" height="55" />
  </a>
</p>

Moli is a production-ready headless browser for AI agents. Its on-demand layout
and rendering design combines a complete browser runtime with a lightweight
resource footprint.

Moli helps your AI agent fetch and extract web pages, search the web, and
automate browser tasks.

Use it through the CLI, CDP, WebDriver Classic, or WebDriver BiDi.

Moli supports Linux, macOS, and Windows.

## Quick start

Give this prompt to your AI agent:

```text
Install the skills under https://github.com/lexmount/moli/tree/main/skills,
follow their instructions to download and install the latest prebuilt Moli
binary, then use moli-webfetch to fetch https://example.com and show me the
result.
```

### Direct installation

On Linux or macOS:

```sh
curl --proto '=https' --tlsv1.2 -fsSL \
  https://github.com/lexmount/moli/releases/latest/download/moli-installer.sh | sh
```

On Windows, run in PowerShell:

```powershell
powershell -ExecutionPolicy ByPass -c "irm https://github.com/lexmount/moli/releases/latest/download/moli-installer.ps1 | iex"
```

## Showcase

<p align="center">
  <a href="assets/moli-game.jpg">
    <img
      src="assets/moli-game.jpg"
      alt="An HTML5 game rendered by Moli and inspected through Chrome DevTools"
      width="1200"
    />
  </a>
</p>

<p align="center">
  <sub>An HTML5 game rendered by Moli and inspected live through Chrome DevTools.</sub>
</p>

<p align="center">
  <a href="assets/moli-devtools-rust-lang.jpg">
    <img
      src="assets/moli-devtools-rust-lang.jpg"
      alt="rust-lang.org rendered by Moli and inspected through Chrome DevTools"
      width="1200"
    />
  </a>
</p>

<p align="center">
  <sub>rust-lang.org rendered by Moli, with its live DOM, CSS, and geometry available in Chrome DevTools.</sub>
</p>

## CLI usage

### Extract a page

Render the page as Markdown with Moli's default completion strategy:

```bash
moli fetch \
  --dump markdown \
  --wait done \
  https://example.com
```

For a direct PDF or DOCX download, `--dump markdown` reads the response locally
and uses the same Markdown renderer as HTML pages. Tagged PDFs follow their
logical reading order. For untagged text, Moli uses positions and font sizes
to infer paragraphs, headings, columns, bullets, and simple numeric tables.
Complex layouts may read out of order. DOCX conversion uses paragraph styles,
numbering, inline formatting, tables, footnotes, and endnotes.

Moli can include link destinations in the output without fetching them.
It does not perform OCR. A document with no extractable text fails without
printing a partial result. Omit `--dump` to keep the original file bytes, or
use `--dump json` to keep the response metadata and Base64 body.

Or directly return a compact, model-friendly semantic tree:

```bash
moli fetch \
  --dump semantic_tree_text \
  --wait-selector body \
  https://example.com
```

For visual output, enable on-demand layout and write a viewport PNG, a full-document PNG, or a paginated PDF:

```bash
moli fetch --layout --dump screenshot https://example.com > page.png
moli fetch --layout --dump screenshot_full https://example.com > full-page.png
moli fetch --layout --dump pdf https://example.com > page.pdf
```

Use `--eval` or `--eval-file` to run a script once after the page is ready.
Moli awaits the returned promise and follows any pending navigation before
writing output. **Form submissions, including POST requests, can reach the
server even when you omit `--dump`.**

Without `--dump`, Moli prints the expression's value captured on the original
page. Add `--dump` to skip serializing that value and export the resulting
page, including the destination of a link click or form submission.

```bash
moli fetch --eval 'document.querySelector("button.show-details").click()' \
  --dump markdown https://example.com
```

An exception or a rejected promise fails the command without emitting output.

Run `fetch --help` for the complete option list, including output formats,
page-load/response waits, profiles, proxy settings, resource policies, and
tracing options.

### Start the automation server

```bash
# Basic automation server for DOM-first workloads
moli serve

# Enable real geometry, coordinate input, and screenshot/screencast surfaces
moli serve --layout

# Also fetch optional image, font, audio, video, media, and text-track resources
moli serve --layout --resource
```

The same endpoint serves all three protocols: CDP, WebDriver Classic, and
WebDriver BiDi. Playwright can connect directly over CDP:

```js
import { chromium } from "playwright";

const browser = await chromium.connectOverCDP("http://127.0.0.1:9222");
const context = browser.contexts()[0];
const page = context.pages()[0] ?? await context.newPage();

await page.goto("https://example.com");
console.log(await page.locator("body").innerText());

await browser.close();
```

The [WebMCP playground](moli-playground/webmcp/README.md) includes a CLI to list
and call any site's native WebMCP tools, plus booking, restaurant, and pizza demos.

## Why Moli

Three qualities matter most for agent workloads, and Moli brings them together:

- **Full-featured** — real JavaScript, DOM, CSS, networking, storage, layout,
  screenshots, and standard automation protocols, all integrated into one
  headless browser.
- **Fast** — most automation requests never need visual rendering, so
  structure-first operations skip layout and paint entirely.
- **Resource-efficient** — layout and pixels are generated only when needed,
  so Moli does not have to continuously maintain and update a fully rendered
  visual state.

What most browser automation tasks actually need is page structure, not a
continuously rendered visual world. Moli treats the native DOM and style state
as the single source of truth, triggering layout or software paint only for
operations that genuinely require them.

| Agent request | What Moli does |
| --- | --- |
| Extract HTML/Markdown, query the DOM, run JS, inspect network/storage | Reads browser runtime state directly — does not trigger layout or paint |
| Read an element's box, hit-test coordinates, send coordinate input | Runs one layout calculation and retains only the latest frozen layout tree |
| Capture a screenshot | Rebuilds from the current DOM/style, replaces the frozen tree, renders a fresh frame, and discards its paint state after use |
| Poll a screencast | Compares generation metadata only; clean state emits no frame, while changed state rebuilds and emits one fresh frame |

<p align="center">
  <a href="assets/moli_ondemand_rendering_flow.svg">
    <img
      src="assets/moli_ondemand_rendering_flow.svg"
      alt="How Moli handles a request: DOM-first by default, with layout and paint built fresh only on demand"
      width="680"
    />
  </a>
</p>

Moli still includes the complete set of capabilities: V8, CSS, layout, text
shaping, hit-testing, software paint, and more. The only difference is *when*
visual work runs and *how long* its results are retained. This cost model is
especially well suited to crawling, browser-use agents, retrieval pipelines,
evaluation environments, and reinforcement-learning workloads.

## Current capabilities

- **Complete web runtime** — streaming HTML parsing, native DOM, V8 JavaScript,
  modules/timers/microtasks/events, iframes and workers, CSS cascade,
  Fetch/XHR/WebSocket, cookies, WebCrypto, and profile-scoped storage
  (localStorage, IndexedDB, OPFS).
- **Extraction-optimized outputs** — the CLI directly produces HTML, Markdown,
  JSON, semantic text trees, and frame-aware serialization, with
  selector/script/response waits and network tracing.
- **Unified automation binary** — CDP, WebDriver Classic, and WebDriver BiDi
  share the same kernel and scheduler. No separate ChromeDriver, geckodriver,
  or browser installation is required.
- **Real visual capabilities on demand** — add `--layout` to enable complete box
  construction, Taffy layout, Parley text layout, layout-backed
  hit-testing/input, viewport
  screenshots, and low-frequency CPU-rendered DevTools screencast frames.
- **Controllable operational options** — profiles, cookies, HTTP cache, proxies,
  resource families, connection limits, timeouts, private-network policy,
  user-agent overrides, diagnostic logging, and network diagnostics are all
  available.

## Moli's relationship with Lexmount

Moli is Lexmount's open-source headless browser; Lexmount Browser is the managed
cloud runtime and control plane built around it.

**The open-source headless browser is fully usable without Lexmount Browser.**

## Cost controls

Expensive browser operations in Moli require an explicit opt-in and are never
enabled by default:

| Mode or option | Behavior |
| --- | --- |
| Default | `LayoutPolicy::Mock` — deterministic geometry in a compatible format, with no real layout or paint |
| `--layout` | `LayoutPolicy::Lazy` — real layout, geometry, hit-testing, coordinate input, screenshots, screencast |
| `--realtime` | `LayoutPolicy::Realtime` — keeps observable screen geometry current and reuses valid layout work |
| `--resource` | Fetch all optional visual/media resource families |
| `--image`, `--font`, `--audio`, `--video`, `--media`, `--text-track` | Enable one specific optional resource family |
| `--profile-dir`, `--http-cache-dir`, `--cookie` | Selectively enable the persistence required by the workload |

With on-demand layout, the first geometry request builds and publishes the
current layout. Ordinary geometry reads use the latest publication until an
explicit refresh, such as a screenshot. Realtime layout updates observable
geometry as the document changes and reuses valid layout work across updates.
A screencast subscription uses a visual-state token to skip frames whose
inputs have stayed the same.

## Architecture

Moli is a standalone browser kernel, not a Chromium wrapper. It is built in
Rust, has its own ownership and lifecycle rules, and relies on:

- `libcurl` — network transport and multi-request runtime
- `html5ever` — HTML parsing
- `rusty_v8` / V8 — JavaScript execution
- Servo/Stylo — selectors, cascade, computed style
- Taffy + Parley — box and text layout
- AnyRender/Vello CPU and the Rust image ecosystem — software rendering

Native DOM and Stylo supply each layout pass. On-demand passes release their
working tree, and Realtime keeps a document-owned working tree and numeric
caches for incremental layout. Each screen publication owns a
DOM-independent `FrozenLayoutTree` with box and fragment geometry, solved SVG
layouts, and CSS layouts embedded by SVG `foreignObject` elements. Geometry,
scrolling, hit testing, and observers query that publication. Captures build a
`PaintSnapshot` with the resources needed to render their output. Realtime can
also retain paint inputs for replay of the current publication.

## Benchmark

The following measurements show Moli's current capability envelope. They cover
real websites, automation clients, Chromium/WPT behavior checks, and a large
nextest regression suite.

| Theme | Tests | Moli |
| --- | --- | --- |
| [Web crawl and fetch](#web-crawl-and-fetch) | Mixed public-web crawl, 192 URLs; [Web Fetch](#web-fetch), 532 live-site tasks and 545 saved pages | 103 useful pages (53.6%); 75.8% task success on live sites and a 55.53 extraction score on saved pages |
| [Browser automation](#browser-automation) | Lexbench-Headless-Browser, 1,308 comparable tasks | 81.9% success; Chrome 99.8% |
| [Resource use](#resource-use) | 557 tasks all four local engines completed; one sample agent episode | 15% of Chrome's CPU time and 13% of its peak memory |
| [Web standards](#web-standards) | Selected WPT tests | 1.612 million tests passed |

### Web crawl and fetch

#### Mixed public-web crawl test

The test covers 192 public URLs from major Chinese and international sites. A
page only counts as successful if it produces meaningful content after
JavaScript runs — an HTTP 200, challenge page, login wall, empty response, or
shell-only application does not count.

| Browser | Useful pages | Success rate | Median time | Median RSS |
| --- | ---: | ---: | ---: | ---: |
| **Moli** | **103** | **53.6%** | **1.43 s** | **73 MiB** |
| Chrome Headless | 101 | 52.6% | 1.43 s | 773 MiB |
| Lightpanda | 85 | 44.3% | 0.97 s | 40 MiB |
| Obscura | 57 | 29.7% | 1.30 s | 39 MiB |

#### Web Fetch

Select a benchmark to compare Moli 1.1.31 (green) with four other browsers.
The gray bar spans the other browsers' scores.

<details name="web-fetch-chart" open>
<summary><strong>Live sites · LexBench-Web-Fetch, 532 tasks</strong></summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/webfetch-live-dark.svg">
  <img alt="Moli passed 403/532 live tasks (75.8%), Chromium 313, Lightpanda 309, Obscura 302 and Kitesurf 231. Moli passed 72/100 access-restricted websites, 53/100 popular sites and 17/30 document and media tasks." src="assets/webfetch-live-light.svg" width="100%">
</picture>

A pass requires both site access and correct content.

[Webstone leaderboard](https://webstone.lexmount.io/?benchmark=lexbench-webfetch&version=v5.0.0) · [Reproduce](https://github.com/lexmount/webstone/blob/main/src/harness/web_fetch/HEADLESS.md) · [Dataset](https://huggingface.co/datasets/Lexmount/LexBench-Web-Fetch/tree/v5.0.0)

<details>
<summary>Exact numbers</summary>

| Method | Overall | Static /102 | Dynamic /100 | Popular /100 | Access-restricted /100 | Articles /100 | Documents and media /30 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Moli | **403/532 · 75.8%** | **91** | **80** | 53 | **72** | **90** | **17** |
| Chromium | 313/532 · 58.8% | 89 | 71 | **57** | 15 | 69 | 12 |
| Lightpanda | 309/532 · 58.1% | 83 | 57 | 55 | 24 | 77 | 13 |
| Obscura | 302/532 · 56.8% | 87 | 44 | 56 | 16 | 84 | 15 |
| Kitesurf | 231/532 · 43.4% | 71 | 30 | 22 | 18 | 77 | 13 |

The last column combines 10 documents, 17 tasks with embedded webpage media and 3 direct media files.
Browsers ran at different times, and Obscura used a different scorer version.

</details>

</details>

<details name="web-fetch-chart">
<summary><strong>Saved pages · WebMainBench, 545 pages</strong></summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/webmainbench-dark.svg">
  <img alt="Overall extraction scores on 545 saved pages. Moli 55.53, Chromium 49.86, Lightpanda 47.27, Kitesurf 46.19 and Obscura 39.04. Moli led on code and table structure, Obscura on full text and formulas, and Chromium on table content." src="assets/webmainbench-light.svg" width="100%">
</picture>

WebMainBench compares Markdown extracted from saved HTML with human annotations.

[Webstone leaderboard](https://webstone.lexmount.io/?benchmark=webmainbench&version=v3.3.0) · [Reproduce](https://github.com/lexmount/webstone/blob/main/src/harness/web_fetch/WEBMAINBENCH.md) · [Dataset](https://huggingface.co/datasets/Lexmount/LexBench-WebMainBench/tree/7b1c20438cf9c2fb9d17dc81fbaa86fb9c4fec25)

<details>
<summary>Exact numbers</summary>

| Method | Overall | Code | Full text | Formulas | Table content | Table structure |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Moli | **55.53** | **91.76** | 41.66 | 63.41 | 49.37 | **31.43** |
| Chromium | 49.86 | 78.66 | 38.77 | 46.32 | **55.26** | 30.32 |
| Lightpanda | 47.27 | 87.73 | 41.54 | 28.87 | 47.43 | 30.78 |
| Kitesurf | 46.19 | 76.26 | 37.09 | 46.56 | 46.39 | 24.62 |
| Obscura | 39.04 | 81.82 | **41.89** | **71.40** | 0.07 | 0.01 |

Overall is the mean of five scores. Full text covers 545 pages, code 110, formulas 113 and both table metrics 81 each.

</details>

</details>

### Browser automation

#### Moli's performance in Lexbench-Headless-Browser

The full [Lexbench-Headless-Browser](https://github.com/lexmount/Lexbench-Headless-Browser)
corpus contains 1,928 tasks covering raw CDP, 13 pinned automation tools
including Playwright, Puppeteer and Selenium, and web-platform semantics. To
include Kitesurf, which is only available as a remote endpoint, the chart below
uses 1,308 comparable tasks. All browsers use the same task selection rules.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/lexbench-five-engine-caliber-b-dark.jpg">
  <img alt="Task success rate of five headless browsers over 1,308 comparable tasks: Chrome 99.8%, Moli 81.9%, Kitesurf 62.1%, Lightpanda 53.3%, Obscura 44.9%" src="assets/lexbench-five-engine-caliber-b-light.jpg" width="100%">
</picture>

**Moli 0.1.1 passed 1,071 tasks, a success rate of 81.88%**, ahead of Kitesurf
at 62.08%, Lightpanda at 53.29%, and Obscura at 44.88%; Chrome, the reference
engine, reached 99.85%. Kitesurf ran at k=1, uncovered tasks count as not
passed, and the reproduction conditions of a remote service differ from those
of local binaries. See the benchmark's
[five-engine report](https://github.com/lexmount/Lexbench-Headless-Browser/blob/kitesurf-eval/docs/reports/five-engine-report-20260813.md)
for the full results.

### Resource use

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/lexbench-efficiency-map-dark.jpg">
  <img alt="Task success rate plotted against median peak memory per task for the four local engines: Chrome at 99.9% and 697 MiB, Moli at 80.7% and 92 MiB, Lightpanda at 43.8% and 34 MiB, Obscura at 39.5% and 39 MiB" src="assets/lexbench-efficiency-map-light.jpg" width="100%">
</picture>

Kitesurf is a remote service, so its CPU, memory, and process counts cannot be
measured. The resource comparison therefore covers only the four local
engines. A separate 557-task run includes only work completed by all four.
Moli's median CPU time per task was **100.6 ms** and its median peak memory was
**92 MiB**; Chrome recorded **687 ms** and **697 MiB**, respectively. Moli used
about 15% of Chrome's CPU time and 13% of its peak memory. See the benchmark's
[resource card](https://github.com/lexmount/Lexbench-Headless-Browser/blob/main/docs/reports/resource-card-20260812.md)
for the methodology and full data.

#### Sample agent workload

| Metric | Moli | Chromium |
| --- | ---: | ---: |
| CDP ready | 34.85 ms | 169.37 ms |
| Episode active p50 | 33.40 ms | 57.13 ms |
| Peak PSS | 102.46 MiB | 348.82 MiB |
| Peak processes / threads | 1 / 24 | 11 / 123 |

### Web standards

#### WPT tests

In the current WPT selection used to validate Moli's agent-browser scope, one
full run passed **1.612 million tests**.

## Project scope

Within the agent-browser scenarios defined in its documentation, Moli is ready
for production use and remains under active development.

Its current intentional boundaries include:

- No GUI browser, persistent window, GPU compositor, or retained multi-frame
  paint architecture.
- It does not pursue pixel-for-pixel parity with Chrome or provide
  high-fidelity Canvas/WebGL/media playback.
- `--layout` supports software screenshots and native CDP/CLI PDF with embedded fonts
  generation, but not every Chrome screenshot or print mode is implemented.

Unsupported protocol paths return explicit errors — Moli never pretends that a
browser action, event, network observation, or visual result occurred.

## Star history

Generated hourly from the stargazer timeline by [lexmount/moli-metrics](https://github.com/lexmount/moli-metrics).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/lexmount/moli-metrics/main/assets/star-history-dark.svg">
  <img alt="Star history of lexmount/moli" src="https://raw.githubusercontent.com/lexmount/moli-metrics/main/assets/star-history.svg" width="100%">
</picture>

## Moli's Friends

Find projects, integrations, and deployment options in
[Awesome Moli](https://github.com/lexmount/awesome-moli).

## Join the Moli community

Ask questions, share what you're building with Moli, or just say hello.

**[Discord](https://discord.gg/4eXGtdWWnq)** · **[WeChat group QR code](assets/moli-feedback-wechat-group.png)**
