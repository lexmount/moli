//! Chrome request header order and the header values that only the network
//! profile adds.
//!
//! Source: Chrome 158, recorded offline against local HTTP/1.1 and HTTP/2
//! servers by scripts/net-profile-chromium-differential.py; fixtures in
//! moli-fetch/src/tests/wire_recorder/fixtures/. Relative order is the same on
//! HTTP/1.1 and HTTP/2. Chrome for Testing 158.0.8127.18 places `cookie`
//! before `priority`; branded Chrome 158.0.8127.109 (the tls.peet.ws
//! reference) places it after, and that is the order used here.
//!
//! libcurl writes Host, Connection and Content-Length / Transfer-Encoding
//! first under the profile (patched http.c), as Chrome's network stack does.

/// Which of Chrome's header layouts a request uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChromeRequestKind {
    /// Top-level and iframe navigations.
    Navigation,
    /// A navigation request that follows a redirect: Chrome re-adds the
    /// client hints after Sec-Fetch-Dest.
    NavigationRedirect,
    /// Subresources, fetch() and XMLHttpRequest.
    Subresource,
    /// CSS font loads: Blink sets Origin itself, so it leads the list.
    Font,
    /// EventSource: Blink sets Accept itself, right after User-Agent.
    EventSource,
    /// CORS preflight (OPTIONS with Access-Control-Request-Method).
    Preflight,
    /// WebSocket opening handshake (HTTP/1.1 Upgrade).
    WebSocket,
}

/// Placeholder for headers Chrome's template does not name (author headers,
/// auth headers, Web Bot Auth, ...); they keep their relative order.
const OTHERS: &str = "";

/// Recorded: everything except the OTHERS slot (Chrome navigations carry no
/// author headers; Moli's `-H`/CDP extra headers go there), Pragma (reload,
/// placed as on EventSource) and Sec-Fetch-Storage-Access (inferred).
const NAVIGATION_ORDER: &[&str] = &[
    "Connection",
    "Pragma",
    "Cache-Control",
    OTHERS,
    "sec-ch-ua",
    "sec-ch-ua-mobile",
    "sec-ch-ua-platform",
    "Upgrade-Insecure-Requests",
    "Content-Type",
    "User-Agent",
    "Origin",
    "Accept",
    "Sec-Fetch-Site",
    "Sec-Fetch-Mode",
    "Sec-Fetch-User",
    "Sec-Fetch-Dest",
    "Sec-Fetch-Storage-Access",
    "Referer",
    "Accept-Encoding",
    "Accept-Language",
    "priority",
    "Cookie",
];

/// Recorded (POST -> 303 -> GET and a GET iframe redirect); Content-Type and
/// Origin of a 307/308 POST redirect are placed as on the first request.
const NAVIGATION_REDIRECT_ORDER: &[&str] = &[
    "Connection",
    "Pragma",
    "Cache-Control",
    OTHERS,
    "Upgrade-Insecure-Requests",
    "Content-Type",
    "User-Agent",
    "Origin",
    "Accept",
    "Sec-Fetch-Site",
    "Sec-Fetch-Mode",
    "Sec-Fetch-User",
    "Sec-Fetch-Dest",
    "Sec-Fetch-Storage-Access",
    "sec-ch-ua",
    "sec-ch-ua-mobile",
    "sec-ch-ua-platform",
    "Referer",
    "Accept-Encoding",
    "Accept-Language",
    "priority",
    "Cookie",
];

/// Recorded, including author headers (`X-Custom` leads; `Content-Type` sits
/// after sec-ch-ua) and Range after Cookie. Chrome keeps Blink's headers in a
/// hash map, so another author header name may land elsewhere in Chrome.
const SUBRESOURCE_ORDER: &[&str] = &[
    "Connection",
    "Pragma",
    "Cache-Control",
    OTHERS,
    "sec-ch-ua-platform",
    "User-Agent",
    "sec-ch-ua",
    "Content-Type",
    "sec-ch-ua-mobile",
    "Accept",
    "Origin",
    "Sec-Fetch-Site",
    "Sec-Fetch-Mode",
    "Sec-Fetch-Dest",
    "Sec-Fetch-Storage-Access",
    "Referer",
    "Accept-Encoding",
    "Accept-Language",
    "priority",
    "Cookie",
    "Range",
];

const FONT_ORDER: &[&str] = &[
    "Connection",
    "Pragma",
    "Cache-Control",
    OTHERS,
    "Origin",
    "sec-ch-ua-platform",
    "User-Agent",
    "sec-ch-ua",
    "sec-ch-ua-mobile",
    "Accept",
    "Sec-Fetch-Site",
    "Sec-Fetch-Mode",
    "Sec-Fetch-Dest",
    "Sec-Fetch-Storage-Access",
    "Referer",
    "Accept-Encoding",
    "Accept-Language",
    "priority",
    "Cookie",
];

/// Recorded same-origin; a cross-origin Origin is placed as on fetch().
const EVENT_SOURCE_ORDER: &[&str] = &[
    "Connection",
    "Pragma",
    "Cache-Control",
    OTHERS,
    "sec-ch-ua-platform",
    "User-Agent",
    "Accept",
    "sec-ch-ua",
    "sec-ch-ua-mobile",
    "Origin",
    "Sec-Fetch-Site",
    "Sec-Fetch-Mode",
    "Sec-Fetch-Dest",
    "Sec-Fetch-Storage-Access",
    "Referer",
    "Accept-Encoding",
    "Accept-Language",
    "priority",
    "Cookie",
];

/// Recorded. Chrome sends no client hints and no Cookie on a preflight, and
/// Sec-Fetch-Mode before Sec-Fetch-Site.
const PREFLIGHT_ORDER: &[&str] = &[
    "Connection",
    OTHERS,
    "Accept",
    "Access-Control-Request-Method",
    "Access-Control-Request-Headers",
    "Origin",
    "User-Agent",
    "Sec-Fetch-Mode",
    "Sec-Fetch-Site",
    "Sec-Fetch-Dest",
    "Referer",
    "Accept-Encoding",
    "Accept-Language",
    "priority",
];

/// Recorded, except Sec-WebSocket-Protocol (not offered in the capture,
/// placed before Extensions) and the OTHERS slot (CDP extra headers).
const WEBSOCKET_ORDER: &[&str] = &[
    "Connection",
    "Pragma",
    "Cache-Control",
    "User-Agent",
    "Upgrade",
    "Origin",
    "Sec-WebSocket-Version",
    "Accept-Encoding",
    "Accept-Language",
    "Cookie",
    "Sec-WebSocket-Key",
    "Sec-WebSocket-Protocol",
    "Sec-WebSocket-Extensions",
    OTHERS,
];

/// HTTP/1.1 `Connection` value Chrome sends; libcurl drops it for HTTP/2.
pub const CONNECTION: &str = "keep-alive";

/// Chrome's coding order. Callers pass only codings the libcurl build can
/// decode, so e.g. `zstd` is never advertised without a decoder.
pub const ACCEPT_ENCODING_ORDER: [&str; 4] = ["gzip", "deflate", "br", "zstd"];

/// Chrome's Accept-Encoding, limited to codings this libcurl build decodes
/// (`identity` if none).
pub fn accept_encoding() -> String {
    let version = curl::Version::get();
    let value = ACCEPT_ENCODING_ORDER
        .iter()
        .filter(|coding| match **coding {
            "gzip" | "deflate" => version.feature_libz(),
            "br" => version.feature_brotli(),
            "zstd" => version.feature_zstd(),
            _ => false,
        })
        .copied()
        .collect::<Vec<_>>()
        .join(", ");
    if value.is_empty() {
        "identity".to_owned()
    } else {
        value
    }
}

/// Chrome's Accept for stylesheets (Fetch `style` destination).
pub const STYLE_ACCEPT: &str = "text/css,*/*;q=0.1";

/// Chrome's Pragma and Cache-Control on a WebSocket handshake and EventSource.
pub const NO_CACHE: &str = "no-cache";

/// Chrome's Cache-Control on a form POST navigation and its redirects.
pub const POST_NAVIGATION_CACHE_CONTROL: &str = "max-age=0";

/// Client hints, which Chrome leaves out of CORS preflights.
pub const CLIENT_HINTS: [&str; 3] = ["sec-ch-ua", "sec-ch-ua-mobile", "sec-ch-ua-platform"];

fn template(kind: ChromeRequestKind) -> &'static [&'static str] {
    match kind {
        ChromeRequestKind::Navigation => NAVIGATION_ORDER,
        ChromeRequestKind::NavigationRedirect => NAVIGATION_REDIRECT_ORDER,
        ChromeRequestKind::Subresource => SUBRESOURCE_ORDER,
        ChromeRequestKind::Font => FONT_ORDER,
        ChromeRequestKind::EventSource => EVENT_SOURCE_ORDER,
        ChromeRequestKind::Preflight => PREFLIGHT_ORDER,
        ChromeRequestKind::WebSocket => WEBSOCKET_ORDER,
    }
}

/// Reorder `headers` into Chrome's layout and use Chrome's name spelling
/// (visible on HTTP/1.1). Unknown headers and repeated names keep their
/// relative order.
pub fn order_request_headers<V>(kind: ChromeRequestKind, headers: &mut [(String, V)]) {
    let template = template(kind);
    let others = template
        .iter()
        .position(|name| name.is_empty())
        .unwrap_or(template.len());
    for (name, _) in headers.iter_mut() {
        if let Some(spelling) = template
            .iter()
            .find(|known| !known.is_empty() && known.eq_ignore_ascii_case(name))
        {
            (*spelling).clone_into(name);
        }
    }
    headers.sort_by_key(|(name, _)| {
        template
            .iter()
            .position(|known| !known.is_empty() && known.as_bytes() == name.as_bytes())
            .unwrap_or(others)
    });
}

/// RFC 9218 `priority` value Chrome sends over HTTP/2 for a request with the
/// given Fetch destination (`""` for fetch()/XHR/EventSource). Recorded:
/// document and iframe `u=0, i`, style and font `u=0`, parser-blocking script
/// `u=1`, image `u=2, i`, video `i` (urgency 3), fetch/XHR/EventSource and
/// preflight `u=1, i`. Audio is placed like video; other destinations use the
/// fetch value. libcurl drops the field on HTTP/1.x, as Chrome does.
pub fn priority(kind: ChromeRequestKind, destination: &str) -> &'static str {
    match (kind, destination) {
        (ChromeRequestKind::Navigation | ChromeRequestKind::NavigationRedirect, _) => "u=0, i",
        (_, "style" | "font") => "u=0",
        (_, "script") => "u=1",
        (_, "image") => "u=2, i",
        (_, "video" | "audio") => "i",
        _ => "u=1, i",
    }
}

#[cfg(test)]
#[path = "headers_tests.rs"]
mod tests;
