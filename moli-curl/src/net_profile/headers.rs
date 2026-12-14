//! Chrome request header order and the header values that only the network
//! profile adds. Source: Chrome 158.0.8127.109 headless, recorded offline
//! against local HTTP/1.1 and HTTP/2 servers (document, iframe, stylesheet,
//! script, image, fetch GET/POST, XHR); relative order is the same on both.

/// Which of Chrome's two header layouts a request uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChromeRequestKind {
    /// Top-level and iframe navigations.
    Navigation,
    /// Subresources, fetch() and XMLHttpRequest.
    Subresource,
}

/// Placeholder for headers Chrome's template does not name (author headers,
/// cache and auth headers, Web Bot Auth, ...); they keep their relative order.
const OTHERS: &str = "";

/// Recorded: sec-ch-ua .. accept-language, priority (HTTP/2), cookie.
/// Not recorded, placed by inference: the OTHERS slot (Chrome sends
/// reload/no-cache Cache-Control and Pragma before client hints), origin and
/// content-type of form POSTs, sec-fetch-storage-access.
const NAVIGATION_ORDER: &[&str] = &[
    "Connection",
    OTHERS,
    "sec-ch-ua",
    "sec-ch-ua-mobile",
    "sec-ch-ua-platform",
    "Origin",
    "Content-Type",
    "Upgrade-Insecure-Requests",
    "User-Agent",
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

/// Recorded, including the author `content-type` slot of fetch() POST.
/// Not recorded: sec-fetch-storage-access (placed by inference).
const SUBRESOURCE_ORDER: &[&str] = &[
    "Connection",
    "sec-ch-ua-platform",
    "User-Agent",
    "sec-ch-ua",
    OTHERS,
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
];

/// HTTP/1.1 `Connection` value Chrome sends; libcurl drops it for HTTP/2.
pub const CONNECTION: &str = "keep-alive";

/// Chrome's coding order. Callers pass only codings the libcurl build can
/// decode, so e.g. `zstd` is never advertised without a decoder.
pub const ACCEPT_ENCODING_ORDER: [&str; 4] = ["gzip", "deflate", "br", "zstd"];

/// Reorder `headers` into Chrome's layout and use Chrome's name spelling
/// (visible on HTTP/1.1). Unknown headers and repeated names keep their
/// relative order.
pub fn order_request_headers<V>(kind: ChromeRequestKind, headers: &mut [(String, V)]) {
    let template = match kind {
        ChromeRequestKind::Navigation => NAVIGATION_ORDER,
        ChromeRequestKind::Subresource => SUBRESOURCE_ORDER,
    };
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
/// given Fetch destination (`""` for fetch()/XHR). Recorded: document and
/// iframe `u=0, i`, style `u=0`, parser-blocking script `u=1`, image `u=2, i`,
/// fetch/XHR `u=1, i`. Font `u=0` is inferred from Chrome's HIGHEST font
/// priority; other destinations use the fetch value.
pub fn priority(kind: ChromeRequestKind, destination: &str) -> &'static str {
    match (kind, destination) {
        (ChromeRequestKind::Navigation, _) => "u=0, i",
        (ChromeRequestKind::Subresource, "style" | "font") => "u=0",
        (ChromeRequestKind::Subresource, "script") => "u=1",
        (ChromeRequestKind::Subresource, "image") => "u=2, i",
        (ChromeRequestKind::Subresource, _) => "u=1, i",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(kind: ChromeRequestKind, input: &[&str]) -> Vec<String> {
        let mut headers: Vec<(String, ())> =
            input.iter().map(|name| ((*name).to_owned(), ())).collect();
        order_request_headers(kind, &mut headers);
        headers.into_iter().map(|(name, ())| name).collect()
    }

    #[test]
    fn navigation_order_matches_the_recorded_chrome_document_request() {
        let moli = [
            "Cookie",
            "Accept",
            "Accept-Encoding",
            "User-Agent",
            "Accept-Language",
            "Upgrade-Insecure-Requests",
            "Sec-Fetch-Mode",
            "Sec-Fetch-Dest",
            "Sec-Fetch-Site",
            "Sec-Fetch-User",
            "Sec-CH-UA",
            "Sec-CH-UA-Mobile",
            "Sec-CH-UA-Platform",
            "priority",
        ];
        assert_eq!(
            names(ChromeRequestKind::Navigation, &moli),
            [
                "sec-ch-ua",
                "sec-ch-ua-mobile",
                "sec-ch-ua-platform",
                "Upgrade-Insecure-Requests",
                "User-Agent",
                "Accept",
                "Sec-Fetch-Site",
                "Sec-Fetch-Mode",
                "Sec-Fetch-User",
                "Sec-Fetch-Dest",
                "Accept-Encoding",
                "Accept-Language",
                "priority",
                "Cookie",
            ]
        );
    }

    #[test]
    fn subresource_order_keeps_author_headers_in_chrome_slot() {
        let moli = [
            "x-b",
            "content-type",
            "Accept",
            "Origin",
            "Sec-Fetch-Mode",
            "x-a",
            "User-Agent",
            "Sec-CH-UA-Platform",
            "Sec-CH-UA",
            "Sec-CH-UA-Mobile",
        ];
        assert_eq!(
            names(ChromeRequestKind::Subresource, &moli),
            [
                "sec-ch-ua-platform",
                "User-Agent",
                "sec-ch-ua",
                "x-b",
                "content-type",
                "x-a",
                "sec-ch-ua-mobile",
                "Accept",
                "Origin",
                "Sec-Fetch-Mode",
            ]
        );
    }
}
