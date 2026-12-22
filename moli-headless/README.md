# Moli Headless

[Moli Headless](include/moli_headless.h) is a C interface for a single
HTTP(S) GET in an embedded browser. Each job owns a fresh ephemeral browser.
It waits for load, optionally waits for a CSS selector and runs caller-supplied
JavaScript in the main document, then serializes the live DOM. The caller
needs no CLI process or CDP port.

Start with [the C11 example](examples/fetch.c) or [run it on a local page](#render-a-page).

## Calling from a binding

1. Check `moli_headless_abi_version()` against `MOLI_HEADLESS_ABI_VERSION`.
   Use the header shipped with the library. Stop before calling any other
   function if the versions differ.
2. Create one job per render. Zero-initialize a request. Supply NUL-terminated
   UTF-8 input strings, keeping them alive through the call. Use an app-private
   writable directory for `temporary_root`, such as Android's `cacheDir`.
   Each job creates its own temporary profile under that parent. Concurrent
   jobs can use the same parent without sharing cookies, web storage, locks
   or response files. The job drops the browser before removing its profile,
   including on cancellation and timeout. Leave the field null to use the
   browser's default temporary storage.
   Set `ca_bundle` to a PEM file when the platform has no default CA bundle.
3. Call `moli_headless_render(job, &request, sizeof request)` on a
   worker thread. The total timeout covers navigation, selector wait and
   script evaluation including Promise settlement and serialization. A zero
   timeout selects 30 s.
   Cancellation from another thread wakes the wait, including a stalled
   navigation. It can also be requested before starting. The blocking call
   returns after browser teardown, which can add time to the budget. A result
   that already completed wins a race with later cancellation.
4. On `MOLI_HEADLESS_OK`, read the HTML, final URL and status from
   `moli_headless_response`. Renderable 4xx and 5xx pages succeed. Iterate
   `[0, header_count)` with `moli_headless_header` to get all field lines on
   the final document response, including repeated names. Preserve the pairs
   in a list. A map with one value per name loses data.
5. On failure, switch on the numeric return code. The UTF-8 error message is
   diagnostic text and may change. HTTP 204, HTTP 205 and downloads return
   `MOLI_HEADLESS_NAVIGATION_ERROR` before the selector wait. An empty HTTP
   200 response can still produce a document.
6. Copy the borrowed byte spans before calling `moli_headless_destroy`. Use
   the explicit length for each span. A header value can contain non-UTF-8
   bytes. Join the render and all possible cancellation calls before destroy.
   Keep the library loaded for the process lifetime, as V8 is process-global.

Recoverable initialization failures, including an unusable `temporary_root`,
return `MOLI_HEADLESS_ENGINE_ERROR`. Build the embedded library with
`CARGO_PROFILE_RELEASE_PANIC=unwind` so the job can also report a Rust panic
on its render thread through that code. The workspace default of
`panic = "abort"` would terminate the host process. A native crash or an
explicit abort still terminates the process.

## Run JavaScript before serialization

Set `javascript` to trusted UTF-8 source to run after the selector matches.
Leave it NULL to skip evaluation. Return the asynchronous work as the last
expression, for example by invoking an async function.

```c
MoliHeadlessRequest request = {
    .url = url,
    .wait_selector = "#price",
    .javascript = "(async () => {"
                  "  const price = await Promise.resolve(42);"
                  "  document.querySelector('#price').textContent = price;"
                  "})()",
};
```

Like `moli fetch --eval-file script.js --dump html`, the result is the updated
HTML. A thrown exception or rejected Promise returns
`MOLI_HEADLESS_SCRIPT_ERROR` with diagnostics in `response.error`. Pending
Promises share the existing cancellation and timeout budget.

## Request size

Pass the size of the request struct, even when some fields are zero. The
library defaults omitted trailing fields when a caller supplies a shorter
layout. To pass just the URL and selector, use
`offsetof(MoliHeadlessRequest, temporary_root)`. A size that cuts through
a field returns `MOLI_HEADLESS_INVALID_ARGUMENT`.

A larger layout returns `MOLI_HEADLESS_UNSUPPORTED_REQUEST_SIZE` before any
network activity. Use a matching library or explicitly choose a supported
prefix on a fresh job if the omitted options are unnecessary.
The original ABI 2 request size is `offsetof(MoliHeadlessRequest, javascript)`.

When adding an option, append the field to the C and Rust request structs
after the previous layout's full size, preserving its tail padding. Define
zero or NULL as the default and handle the field in `Options::parse`. Keep
published sizes in `PREFIX_SIZES`. Add new accessors for additional outputs
because the response is returned by value.

## Use an embedded CDP session

Use `moli_cdp_create(temporary_root, ca_bundle)` on a worker thread for
multiple actions on the same page. Each handle owns an independent browser,
a disposable profile and a worker thread. Commands and events travel over
bounded in-memory channels. There is no child process, port or HTTP endpoint.
Only give the handle to trusted application code.

1. Send one UTF-8 CDP JSON message per `moli_cdp_send`, without a trailing NUL.
   The browser endpoint accepts `Target.createTarget` followed by
   `Target.attachToTarget` with `flatten: true`. Put the returned `sessionId`
   on page commands such as `Runtime.evaluate`.
2. Run one continuous reader using `moli_cdp_receive`. Copy the returned
   byte span before receiving again. Match responses by ID and route events
   separately. Keep draining events even when no command is outstanding.
3. Both operations take a timeout in milliseconds. Use zero to poll.
   `MOLI_HEADLESS_TIMEOUT` means the operation transferred no message. A
   receive timeout does not cancel a command already sent. The input limit
   is 64 MiB per command. A slow reader can exhaust the CDP writer budget
   and cause disconnection.
4. Call `moli_cdp_close` to stop a session and wake blocked callers.
   `MOLI_CDP_CLOSED` signals the end of the stream. Join all callers before
   `moli_cdp_destroy`, which waits for teardown. To shut down through the
   protocol, read the `Browser.close` reply before destroying the session.

See the [C smoke client](examples/smoke.c) for a complete command round trip.

## Build the C examples on Linux

Run from the repository root with the usual Moli build prerequisites.

```sh
cargo nextest run -p moli-headless
CARGO_PROFILE_RELEASE_PANIC=unwind cargo rustc --locked -p moli-headless \
  --release --lib --crate-type staticlib -- --print native-static-libs
```

Link [the fetch example](examples/fetch.c) and [the smoke test](examples/smoke.c)
with the flags printed by Cargo.
For example, on Linux with fontconfig and the GNU C++ runtime installed, run

```sh
for example in fetch smoke; do
  cc -std=c11 -O2 -I moli-headless/include "moli-headless/examples/$example.c" \
    target/release/libmoli_headless.a -Wl,--gc-sections \
    -lstdc++ -lfontconfig -lfreetype -lz -lpthread -lm -ldl -o "target/headless-$example"
done
```

## Render a page

`target/headless-fetch URL [CSS_SELECTOR [TIMEOUT_MS]]` writes the rendered
HTML to stdout. It writes the HTTP status, final URL and all response headers
to stderr. Treat that output as sensitive because it can include cookies.
Use an empty selector (`""`) to set a timeout without waiting for an element.

To try it offline, serve the [sample page](examples/product.html) locally.

```sh
python3 -m http.server 8765 --bind 127.0.0.1 --directory moli-headless/examples
```

In another terminal, wait up to five seconds for JavaScript to insert the price.

```sh
NO_PROXY=127.0.0.1 no_proxy=127.0.0.1 \
  target/headless-fetch http://127.0.0.1:8765/product.html '#price' 5000 \
  > target/product.html 2> target/product.headers
head -1 target/product.headers
grep -F '<p id="price">42</p>' target/product.html
```

## Run the smoke test

```sh
env -u HTTP_PROXY -u HTTPS_PROXY -u ALL_PROXY -u http_proxy -u https_proxy -u all_proxy \
  target/headless-smoke
```

The test serves a local HTTP 418 page with two cookies and a DOM mutation
scheduled from JavaScript. It also checks cancellation before navigation.
