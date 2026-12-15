# Native HTTP and WebSocket runtime

## Module boundaries

| Module | Responsibility |
| --- | --- |
| `runtime.rs`, `runtime/owner.rs` | Runtime ownership and the single native thread: submit handling, shutdown, `perform`, completion dispatch and `poll` |
| `http.rs`, `http/registry.rs`, `http/scheduling.rs` | HTTP request capability, priority/origin admission, DNS/deadlines and transfer completion |
| `websocket/connector.rs`, `websocket/connection.rs` | WebSocket submission capability and the caller/owner I/O endpoints, including independent send completion |
| `websocket/registry.rs`, `websocket/session.rs` | Resident native connections, handshake and frame I/O |
| `websocket/readiness.rs` | I/O admission, extra socket interests and applying the shared poll's readiness results |
| `websocket/standalone.rs` | Convenience owner using the same runtime for standalone callers |
| `dns_adapter.rs`, `doh.rs`, `tls.rs` | Shared DNS and TLS configuration |

The owner dispatches to concrete HTTP and WebSocket registries. HTTP completion
removes a transfer; WebSocket handshake completion keeps its handle resident.
Both registries preserve the easy handle's error details when interpreting
`CURLMSG_DONE`. Only `runtime/owner.rs` calls `perform`, `messages` and `poll`.
Read that file first when investigating scheduling or thread shutdown.

Public exports remain at `moli_curl::*` for HTTP/runtime and
`moli_curl::websocket::*` for WebSocket. Neither protocol's request capability
owns the native thread. Shared owner counters live in `runtime/diagnostics.rs`;
the diagnostics switch and log fields below remain compatible.

`moli-curl` owns native connections and frame I/O. Browser message assembly,
UTF-8 checks, command admission and the close handshake live in `moli-websocket`.
The native owner keeps reads and writes independent and parks I/O after AGAIN
until the corresponding socket is signalled. It shares one spare receive Vec;
successful reads transfer that Vec to the event consumer.

## Direct DNS over HTTPS

Moli's shared resolver uses system DNS by default. With `--doh-url`, it
queries an HTTPS resolver for direct HTTP(S) and WebSocket requests.
For example, a resolver on the local machine can be configured like this.

```sh
moli fetch --doh-url https://resolver.example/dns-query \
  --http-host-resolve resolver.example:443:127.0.0.1 \
  --ech hard https://www.example.org/
```

The resolver's hostname uses system DNS unless pinned. Its certificate is
verified even when verification of the origin is disabled. A custom
`--ca-cert` bundle also applies to the resolver. The resolver receives no
origin client credentials. A pinned origin keeps its addresses and can still
use a DNS HTTPS record for TLS Encrypted Client Hello (ECH).

Moli uses ECH metadata only for the original hostname or a canonical name
shared by all returned addresses. A pin identifies only the original hostname.
In an HTTPS ServiceMode record, `.` refers to [that record's owner](https://www.rfc-editor.org/rfc/rfc9460.html#section-2.5.2).
An HTTPS alias can therefore lead to a different service whose keys Moli
will skip. For a service on port 8443 that uses the addresses of
`www.example.org`, the HTTPS record at `_8443._https.www.example.org`
should specify `www.example.org.` as its target.

System DNS and DoH share the bounded worker pool, in-flight coalescing and
per-runtime cache. A worker sends the DNS questions on a separate HTTPS
connection outside the origin connection limits. This also works when the
requested site and the resolver share a host and port.

The cache lifetime includes negative answers. For example, an empty AAAA
response limits how long Moli can reuse the combined result even when the
A records have a long TTL. Without an applicable SOA, Moli can use those
addresses for the current request and must query again on the next lookup.

`--block-private-networks` and `--block-cidrs` apply both to the resolver's
bootstrap addresses and to all A and AAAA results, including cached answers
and fixed addresses. The local resolver above requires loopback access.
If any address is blocked or either address query fails, the request fails.
Only the admitted addresses are passed to curl, with no system DNS retry.

On Unix, `--doh-url` defaults to `--ech true`, which allows a regular TLS
handshake when no usable ECH configuration is available. Use `--ech hard`
to require ECH on TLS connections or `--ech false` for DoH alone. Windows
uses Schannel and supports DoH alone. The ECH setting does not upgrade
plaintext HTTP or WebSocket URLs to TLS.

Proxy routes keep proxy-side target resolution. Hard mode rejects proxied
TLS connections and IP-literal TLS targets.

### DoH and ECH regression tests

Run the resolver, transport and TLS cases locally from the workspace root.
The transport tests use loopback servers. The ECH handshake tests require
the Unix AWS-LC backend.

```sh
cargo nextest run -p moli-dns-resolver -p moli-curl -p moli-fetch \
  -E 'package(moli-dns-resolver) | test(doh) | test(hard_ech)'
```

These Rust tests adapt scenarios from pinned browser tests using Moli's own
fixtures. Links identify the upstream cases and the local assertions.

| Upstream scenarios | Moli coverage |
|---|---|
| Firefox [`test_follow_cnames_same_response`](https://github.com/mozilla-firefox/firefox/blob/fe174cf273ba9ec243633da2d4f32cebae81fdbd/netwerk/test/unit/test_trr_cname_chain.js#L50), [`test_trr_casing`](https://github.com/mozilla-firefox/firefox/blob/fe174cf273ba9ec243633da2d4f32cebae81fdbd/netwerk/test/unit/test_trr_case_sensitivity.js#L29) and [`ignoreUnknownTypes`](https://github.com/mozilla-firefox/firefox/blob/fe174cf273ba9ec243633da2d4f32cebae81fdbd/netwerk/test/unit/test_trr_decoding.js#L28) | [CNAME resolution](../moli-dns-resolver/src/doh/tests.rs) checks mixed-case, unordered chains in one or two messages, query counts and TTL. |
| Firefox [`testPortPrefixedName`](https://github.com/mozilla-firefox/firefox/blob/fe174cf273ba9ec243633da2d4f32cebae81fdbd/netwerk/test/unit/test_trr_httpssvc.js#L989) and Chromium [`IgnoresHttpsRecordWithUnsupportedMandatoryParam`](https://github.com/chromium/chromium/blob/76d9e48511358fa6346f404cf60000dfb8ae6aa5/net/dns/dns_response_result_extractor_unittest.cc#L1067), [`IgnoresHttpsRecordWithMismatchingPort`](https://github.com/chromium/chromium/blob/76d9e48511358fa6346f404cf60000dfb8ae6aa5/net/dns/dns_response_result_extractor_unittest.cc#L1376) and [`IgnoresAdditionalHttpsRecords`](https://github.com/chromium/chromium/blob/76d9e48511358fa6346f404cf60000dfb8ae6aa5/net/dns/dns_response_result_extractor_unittest.cc#L1857) | [HTTPS service selection](../moli-dns-resolver/src/doh/tests/https.rs) checks the selected config and preserves the original addresses. |
| Chromium [`HttpsPostTestNoCookies`](https://github.com/chromium/chromium/blob/76d9e48511358fa6346f404cf60000dfb8ae6aa5/net/dns/dns_transaction_unittest.cc#L2620), [`HttpsPostNoContentLength`](https://github.com/chromium/chromium/blob/76d9e48511358fa6346f404cf60000dfb8ae6aa5/net/dns/dns_transaction_unittest.cc#L2667), `HttpsPostWithBadRequestResponse`, `HttpsPostWithWrongType` and [`HttpsPostWithNoType`](https://github.com/chromium/chromium/blob/76d9e48511358fa6346f404cf60000dfb8ae6aa5/net/dns/dns_transaction_unittest.cc#L2801) | [DoH transport](../moli-fetch/src/tests/tls_credentials/doh/transport.rs) checks cookie isolation in both directions, chunked responses, status and media type. |
| Chromium [`HttpsGetResponseTooLargeWithoutContentLength`](https://github.com/chromium/chromium/blob/76d9e48511358fa6346f404cf60000dfb8ae6aa5/net/dns/dns_transaction_unittest.cc#L2783) | [Response body collector](src/doh.rs) enforces the DNS message size limit across writes for Moli's POST transport. |
| Chromium [`ECHWrongKeys`](https://github.com/chromium/chromium/blob/76d9e48511358fa6346f404cf60000dfb8ae6aa5/net/socket/ssl_client_socket_unittest.cc#L6260), `ECHSecurelyDisabled`, [`InvalidECHConfigList`](https://github.com/chromium/chromium/blob/76d9e48511358fa6346f404cf60000dfb8ae6aa5/net/socket/ssl_client_socket_unittest.cc#L6399), [`ECHModeStrictUnusableConfig`](https://github.com/chromium/chromium/blob/76d9e48511358fa6346f404cf60000dfb8ae6aa5/net/socket/ssl_client_socket_unittest.cc#L6581) and `ECHModeOpportunisticUnusableConfig` | [TLS handshakes](../moli-fetch/src/tests/tls_credentials/doh/ech.rs) distinguish rejection, unusable versions and malformed lists. Hard mode stops on rejection. These tests do not implement Chromium's retry-config handling. |
| Firefox [`h1Advertised` through `unknownAdvertised`](https://github.com/mozilla-firefox/firefox/blob/fe174cf273ba9ec243633da2d4f32cebae81fdbd/netwerk/test/unit/test_httpssvc_ech_with_alpn.js#L224) | [ECH with advertised ALPN](../moli-fetch/src/tests/tls_credentials/doh/ech.rs) checks server acceptance and HTTP success for all six advertisements when default protocols are allowed. |

## TLS trust

On macOS, HTTPS, WSS, DoH and HTTPS proxy connections use libcurl's Apple SecTrust
integration by default. AWS-LC still handles TLS; SecTrust evaluates certificate
trust through the operating system. The pinned curl-rust build enables this
integration and avoids automatically selecting a CA file or directory, which
would disable libcurl's default SecTrust selection.

An explicit `CurlTlsConfig::ca_cert` (`--ca-cert` in the CLI) takes precedence
over certificate environment variables. Otherwise, `SSL_CERT_FILE` and
`SSL_CERT_DIR` select file-based verification for origins, DoH and HTTPS proxies.
These explicit sources use the existing TLS backend's verifier, without adding
the system trust store. Certificate-chain and hostname verification remain
enabled by default. Other platforms retain their existing trust configuration.

The `macOS TLS trust` workflow builds the AWS-LC/SecTrust combination on
`macos-latest`. Its `apple_sectrust` integration test covers HTTPS, WSS,
HTTPS proxy verification, rejected chains and hostnames, and CA file/directory
overrides. It checks libcurl's verifier diagnostics during real local handshakes.
The test is ignored in normal runs because it temporarily installs a test CA in
the system keychain and administrator trust domain; it is restricted to ephemeral
macOS CI runners. Admin trust settings look up certificates in the system keychain,
so a temporary user keychain cannot supply this trust anchor. The test first checks
system trust with `security verify-cert`, then cleans up its trust setting and
deletes only its generated CA by fingerprint. A normal macOS test also checks that
Apple's verifier accepts the generated chain with an explicit anchor and rejects
incorrect anchors and hostnames, without modifying any keychain or trust setting.

## Network profile

`NetProfile::Chrome` (`--net-profile chrome`) is opt-in; `default` keeps the
existing wire format, pinned by the `default_*` tests in
`moli-fetch/src/tests/net_profile.rs`. All Chrome constants live in
`src/net_profile.rs` and `src/net_profile/` except the HTTP/2 ones, which the
bundled libcurl needs in C (`vendor/curl-sys-0.4.91/moli_http2_profile.c`).
The profile is per handle: the patched libcurl recognises a Chrome handle by
its SSL_CTX callback (`moli_net_profile.c`), so default handles in the same
process keep the default wire format.

Reference data comes from real Chromium hitting local servers:
`scripts/net-profile-chromium-differential.py capture` records each request
class (navigations, form POST and its 303, subresources, fetch/XHR, CORS
preflights, EventSource, WebSocket, through HTTP CONNECT and SOCKS5 proxies),
and `table` compares Chromium with Moli. Fixtures from Chrome for Testing
158.0.8127.18 are in `scripts/net_profile_wire/fixtures/`.

Matches Chrome 158: TLS cipher and extension sets with GREASE and per-connection
extension permutation, supported groups incl. X25519MLKEM768, signature
algorithms, ALPN, ALPS (new codepoint, only next to h2), brotli certificate
compression, OCSP and SCT requests, session tickets, ECH GREASE (same 144-240
byte payload distribution); HTTP/2 SETTINGS, connection window, pseudo-header
order; HEADERS priority with Chrome's stream dependency chain and
urgency-derived weight; request-header order and `priority` per request class
over HTTP/2 and HTTP/1.1 (Connection after Host, Content-Length first, no
`priority` on HTTP/1.1); the wss handshake (ALPN http/1.1, header order); the
CONNECT request (Host, Proxy-Connection, User-Agent).

Does not match:

- AWS-LC 5.11 (aws-lc-sys 0.46) has no Trust Anchor Identifiers extension, so
  JA4 reads `t13d1516h2` instead of `t13d1517h2`, with a different extension
  hash. It also has no GREASE value for signature_algorithms (JA4 ignores it).
- Header values: no `zstd` (this libcurl cannot decode it) and no `image/jxl`
  (no decoder); the wss handshake has no Accept-Language and no
  permessage-deflate offer.
- Stream dependencies follow Chrome's algorithm, but which streams are still
  open depends on Moli's own fetch timing.
- Credentials sent by libcurl itself (CURLOPT_PROXYUSERPWD) come before the
  Chrome CONNECT fields; a Proxy-Authorization header comes last (Chromium source order, not
  captured).

It is not a guarantee against bot detection: JavaScript, IP reputation and
behaviour signals are out of its reach.

## Enable counters

Set `MOLI_CURL_WEBSOCKET_DIAGNOSTICS=1` before creating the runtime and enable
INFO logging for the `moli_curl_websocket` tracing target. The owner emits an
aggregate about once per second and a final partial window when it exits.
Diagnostics are disabled by default; disabled diagnostics do not request
per-turn or per-poll timestamps. Counters are maintained on the owner thread.

| Fields | Meaning |
| --- | --- |
| `owner_thread` | Identifies the owner when more than one runtime emits reports |
| `turns`, `progressed_turns` | Owner rounds and rounds with native WebSocket I/O progress |
| `sessions` | Attached sessions, including opening handshakes |
| `read_bytes`, `written_bytes` | Payload bytes returned by receive / consumed by native send |
| `read_frames`, `written_frames` | Completed native frames; a fragmented browser message has multiple frames |
| `read_again`, `write_again` | Native operations that returned AGAIN |
| `receive_allocations` | Allocations of the owner's receive buffer |
| `polls`, `zero_timeout_polls` | All poll calls and calls explicitly requested with zero timeout |
| `requested_wait_ns`, `actual_wait_ns`, `max_wait_ns` | Sum of requested waits, sum of actual poll durations, maximum actual duration |
| `fast_no_io_polls`, `max_fast_no_io_streak` | Positive-timeout polls returning in less than 100 microseconds after a round without WebSocket I/O progress; total and longest consecutive streak |

Zero-timeout polls are expected while draining buffered work. A long sequence
of fast positive-timeout polls together with AGAIN and no byte/frame progress
is useful evidence for investigating a busy loop. Command and handshake
wakeups can also return early, so this counter is a diagnostic hint rather
than an automatic failure condition. Streaks carry over between log windows.
Actual poll duration includes time executing the poll call and time descheduled;
it is not a measurement of sleeping time alone. Compare it with owner CPU time.

Logs contain aggregate counts, with no URLs, request headers or payloads.
The current binding does not expose a TLS operation's actual cross-direction
wait. Ordinary WSS/backpressure coverage does not prove that all TLS wait
directions have been exercised.

## Local workload

Build the standalone probe once:

```sh
cargo build --release -p moli-curl --example websocket_owner_probe
```

Run individual workloads using the same duration:

```sh
target/release/examples/websocket_owner_probe --scenario idle --idle 128 --seconds 3
target/release/examples/websocket_owner_probe --scenario active --idle 1 --seconds 3
target/release/examples/websocket_owner_probe --scenario active --idle 32 --seconds 3
target/release/examples/websocket_owner_probe --scenario active --idle 128 --seconds 3
target/release/examples/websocket_owner_probe --scenario slow-read --idle 0 --seconds 3
target/release/examples/websocket_owner_probe --scenario wss --idle 0 --seconds 3
MOLI_CURL_WEBSOCKET_DIAGNOSTICS=1 target/release/examples/websocket_owner_probe --scenario active --idle 128 --seconds 3
```

`--idle` counts quiet connections; active scenarios add one connection. The
total must be between 1 and 255. The peer and owner run in separate threads
inside the probe. `slow-read` spaces peer reads by 2 ms to create send
backpressure. `wss` pauses native reading for 100 ms during the measured window,
then resumes it; its generated certificate is used only for the local fixture.

The probe validates payload content and reports elapsed time, transferred
payload bytes, MiB/s and owner-thread CPU time. On Linux, CPU time comes from
the owner's `/proc/self/task/*/schedstat`; on other platforms it is unavailable.
It excludes a fixed warmup and connection teardown. Native send completion
counts local consumption, not acknowledgement by the peer.

For comparisons, alternate binaries/configurations under the same conditions
and record several runs. Avoid concurrent builds or test suites while measuring.
CPU/throughput measurements are observations, not CI pass thresholds. Deterministic
CI regressions cover idle receive attempts, buffer allocation counts, retained
Chunk contents, WSS recovery, peer EOF and send progress under backpressure.

## Shared HTTP and WebSocket runtime

`CurlMultiRuntime::websocket_connector()` admits WebSockets to the same native
owner, Multi and poll loop as HTTP. HTTP completions remove an easy handle;
WebSocket handshake completion leaves it attached until the connection ends.
`CurlWebSocketRuntime` is a standalone wrapper around this same driver.

The connector is a request capability: retaining it does not retain the runtime
owner, and an explicitly supplied closed connector fails without a standalone
fallback. Fetch, Page and Worker use the connector from their network runtime.
The Fetch semantic thread and WebSocket Tokio session thread remain separate.

HTTP/1, HTTP/2 and WebSocket sockets share the Multi's default connection pool
and its host/total connection limits. A live WebSocket consumes one connection;
additional HTTP/2 streams can reuse an existing socket. Work requiring a new
connection waits when the pool is full, and that wait counts towards its HTTP
request or WebSocket handshake deadline. No protocol has reserved connections.
Long-lived WebSockets can therefore keep new HTTP connections waiting until
their deadline. Established WebSockets must never be evicted as idle HTTP
connections; the pinned curl fork protects them in both eviction paths.

The native WebSocket admission bound (255 pending/open sessions), event queue
and frame/message memory limits remain separate work and memory bounds. They
do not grant additional sockets beyond the shared pool limits. WebSocket
transport still uses HTTP/1.1 Upgrade; it does not implement RFC 8441.

In shared mode, poll/turn counters include HTTP work and HTTP wakeups. A fast
poll with no WebSocket byte progress can therefore reflect useful HTTP work.

Compare a shared owner with two separate owners in the same release binary:

```sh
target/release/examples/websocket_owner_probe --http separate --scenario active --idle 32 --seconds 5
target/release/examples/websocket_owner_probe --http shared --scenario active --idle 32 --seconds 5
```

`--http` defaults to `off`. Both enabled modes use an HTTP/1.1 keepalive peer,
16 warmup requests and a sequential offered load of up to 100 requests/s.
They report HTTP request count and p50/p95 latency, WebSocket throughput,
native owner count and the sum of native owner CPU time. The HTTP producer,
local peer and Tokio executor CPU are excluded. This measures native scheduling
coexistence, not HTTP/2 throughput or end-to-end browser page performance.
The Fetch regression tests separately verify real TLS HTTP/2 multiplexing while
WS/WSS reads are paused and after the WebSocket close handshake.

HTTP uses `runtime.http_sender().submit(job)` and WebSocket uses
`runtime.websocket_connector().connect(request)`. Only the runtime owns shutdown
and join; neither request handle does, and the runtime itself is not cloneable.

The browser WebSocket API takes the connector as an explicit spawn argument.
`ConnectOptions` contains only request configuration. Callers without a network
owner must choose `spawn_standalone_connection` (or its handshake-pause variant)
explicitly; scoped connection failures never select another owner.
