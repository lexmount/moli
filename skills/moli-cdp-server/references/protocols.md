# CDP server guide

`moli serve` exposes a CDP endpoint for remote automation clients.

## Server

```bash
moli serve
moli serve --layout
moli serve --layout --resource
moli serve --host 127.0.0.1 --port 9333 --layout
```

Defaults:

- Host: `127.0.0.1`
- Port: `9222`

## Endpoint map

| Surface | Endpoint |
| --- | --- |
| CDP discovery | `http://127.0.0.1:9222/json/version` |
| CDP targets | `http://127.0.0.1:9222/json/list` |
| CDP protocol | `http://127.0.0.1:9222/json/protocol` |

CDP discovery returns the browser WebSocket URL; prefer discovery over
hard-coding a `/devtools/...` path.

## Client selection

- Use Playwright's `connectOverCDP` / `connect_over_cdp` for existing
  Playwright code.
- Use Puppeteer's `connect` with Moli's browser WebSocket URL for existing
  Puppeteer code.
- Use raw CDP only when the client library cannot express the required command
  or event.

## Runtime options

- Add `--layout` for real geometry, coordinate input, screenshots, PDFs, and
  screencasts.
- Add individual resource flags or `--resource` when visual/media assets must
  load. A screenshot or layout comparison needs at least one of them: with no
  resource flag at all an `<img>` reports `naturalWidth === 0` and its box stays
  empty, so a diff against a real browser reports "many images missing" while
  every request the page made returned 200.
- Read these three states apart before concluding anything about a page:

  ```bash
  page.evaluate(() => [...document.images].map(i => [i.className, i.naturalWidth]))
  ```

  - `naturalWidth > 0` — the resource arrived.
  - `0` with no resource flag — the family was never requested; add `--resource`
    or the narrow flag (`--image`, `--font`) for the family you need.
  - `0` with the flag present — the resource is still pending or already failed.
    Check the resource state through CDP rather than blaming the flag; the
    intrinsic size only appears once a load reaches `Ready`.

  Only the second case is a flag problem. The third is a page or network
  problem that will not improve by adding flags.
- Add `--profile-dir` for persistent storage and cookies.
- Add `--cookie` to import cookies.
- Configure proxy and connection controls on `moli serve`.
- Add `--block-private-networks` or `--block-cidrs` for untrusted navigation.
- Keep loopback binding unless remote clients genuinely require exposure.

## Capture deadlines

Set a deadline in the automation client for each screenshot, MHTML archive,
or DOM snapshot. The page load deadline only bounds the wait for navigation.
`moli serve --timeout` does not set a deadline for CDP commands.

If a load handler blocks the renderer, `Page.captureScreenshot`,
`Page.captureSnapshot`, and `DOMSnapshot.captureSnapshot` can stay pending.
Report a capture timeout when the client deadline expires. Keep command IDs
unique so a late reply cannot satisfy a retry.

If you control the page, choose how to recover. `Runtime.terminateExecution`
interrupts the running script and can allow pending captures to finish.
`Target.closeTarget` discards the page. On detach, retire the session's
outstanding requests without waiting for individual replies.

## Full-document screenshots

With `--layout`, request an automatic full-document PNG by omitting `clip` and
setting `captureBeyondViewport`:

```json
{
  "method": "Page.captureScreenshot",
  "params": { "format": "png", "captureBeyondViewport": true }
}
```

- Automatic full-document capture requires CSS width and height to each be less
  than 131,072 pixels; equality is rejected.
- An explicit page-coordinate `clip` bypasses that whole-document entry check,
  but must have positive dimensions.
- Moli renders one complete bitmap. It does not stitch tiles or automatically
  downscale, so device-pixel, encoder, backend, and memory limits can fail
  earlier than the CSS boundary.
- Tile explicit clips in the client when one bitmap cannot fit. Keep each clip
  within the active raster and encoder limits.

## Troubleshooting

1. Confirm the Moli process is still running.
2. Probe `/json/version` using the exact host and port.
3. Ensure the client attaches or connects remotely instead of launching a
   bundled browser.
4. Remove Chrome-only launch flags and `executablePath` settings.
5. Enable `--layout` when a failure involves real geometry or visual output.
6. Enable only the resource families the page requires.
7. Check the installed Moli version's `serve --help`.
8. Treat an explicit unsupported protocol error as a capability boundary; do
   not mask it with a synthetic success.
