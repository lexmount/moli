# Browser benchmark Field

The [upstream benchmark by Atharvsinh Jadav](https://github.com/Atharvsinh-codez/browser-benchmark/tree/8bdfc9f1078e11a473821ff9eaad99c307caf812)
declares ISC in its package.json. The original site.mjs, field/fixture.mjs and
field/measure.mjs are included unchanged. The two field modules live in
`driver/` here. The launcher is adapted for explicitly selected binaries.
The [Books to Scrape](https://books.toscrape.com/) catalog and expected
results are the ten upstream files in `fixtures/`. Keep their original
whitespace because the benchmark measures HTML parsing. To reproduce the
files from a local checkout of the upstream repository, run this command
from `moli-benchmark/blood-bench/`.

```sh
git -C /path/to/browser-benchmark archive 8bdfc9f1078e11a473821ff9eaad99c307caf812 fixtures | tar -xf -
```

## ISC license

Copyright (c) 2026 Atharvsinh Jadav

Permission to use, copy, modify, and/or distribute this software for any
purpose with or without fee is hereby granted, provided that the above
copyright notice and this permission notice appear in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
