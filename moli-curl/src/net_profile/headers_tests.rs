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

/// Chrome 158 form POST: content-length (libcurl), cache-control, client
/// hints, upgrade-insecure-requests, content-type, user-agent, origin, ...
#[test]
fn navigation_post_places_content_type_and_origin_like_chrome() {
    let moli = [
        "Origin",
        "Content-Type",
        "Referer",
        "Cache-Control",
        "User-Agent",
        "Accept",
        "Sec-CH-UA",
        "Upgrade-Insecure-Requests",
    ];
    assert_eq!(
        names(ChromeRequestKind::Navigation, &moli),
        [
            "Cache-Control",
            "sec-ch-ua",
            "Upgrade-Insecure-Requests",
            "Content-Type",
            "User-Agent",
            "Origin",
            "Accept",
            "Referer",
        ]
    );
}

#[test]
fn navigation_redirect_moves_client_hints_after_fetch_metadata() {
    let moli = [
        "Sec-CH-UA",
        "Sec-CH-UA-Platform",
        "User-Agent",
        "Sec-Fetch-Dest",
        "Referer",
        "Upgrade-Insecure-Requests",
    ];
    assert_eq!(
        names(ChromeRequestKind::NavigationRedirect, &moli),
        [
            "Upgrade-Insecure-Requests",
            "User-Agent",
            "Sec-Fetch-Dest",
            "sec-ch-ua",
            "sec-ch-ua-platform",
            "Referer",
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
        "Cache-Control",
        "Pragma",
    ];
    assert_eq!(
        names(ChromeRequestKind::Subresource, &moli),
        [
            "Pragma",
            "Cache-Control",
            "x-b",
            "x-a",
            "sec-ch-ua-platform",
            "User-Agent",
            "sec-ch-ua",
            "Content-Type",
            "sec-ch-ua-mobile",
            "Accept",
            "Origin",
            "Sec-Fetch-Mode",
        ]
    );
}

#[test]
fn font_and_event_source_follow_their_recorded_layouts() {
    let moli = [
        "Accept",
        "User-Agent",
        "Sec-CH-UA-Platform",
        "Origin",
        "Sec-CH-UA",
    ];
    assert_eq!(
        names(ChromeRequestKind::Font, &moli),
        [
            "Origin",
            "sec-ch-ua-platform",
            "User-Agent",
            "sec-ch-ua",
            "Accept"
        ]
    );
    assert_eq!(
        names(ChromeRequestKind::EventSource, &moli),
        [
            "sec-ch-ua-platform",
            "User-Agent",
            "Accept",
            "sec-ch-ua",
            "Origin"
        ]
    );
}

#[test]
fn preflight_and_websocket_follow_their_recorded_layouts() {
    let preflight = [
        "Sec-Fetch-Site",
        "Sec-Fetch-Mode",
        "Origin",
        "User-Agent",
        "Access-Control-Request-Method",
        "Accept",
    ];
    assert_eq!(
        names(ChromeRequestKind::Preflight, &preflight),
        [
            "Accept",
            "Access-Control-Request-Method",
            "Origin",
            "User-Agent",
            "Sec-Fetch-Mode",
            "Sec-Fetch-Site",
        ]
    );
    let websocket = [
        "Sec-WebSocket-Key",
        "Origin",
        "User-Agent",
        "Cookie",
        "Upgrade",
        "Sec-WebSocket-Version",
        "Pragma",
    ];
    assert_eq!(
        names(ChromeRequestKind::WebSocket, &websocket),
        [
            "Pragma",
            "User-Agent",
            "Upgrade",
            "Origin",
            "Sec-WebSocket-Version",
            "Cookie",
            "Sec-WebSocket-Key",
        ]
    );
}

#[test]
fn priority_values_match_the_chrome_capture() {
    use ChromeRequestKind::*;
    assert_eq!(priority(Navigation, "document"), "u=0, i");
    assert_eq!(priority(NavigationRedirect, "iframe"), "u=0, i");
    assert_eq!(priority(Subresource, "style"), "u=0");
    assert_eq!(priority(Font, "font"), "u=0");
    assert_eq!(priority(Subresource, "script"), "u=1");
    assert_eq!(priority(Subresource, "image"), "u=2, i");
    assert_eq!(priority(Subresource, "video"), "i");
    assert_eq!(priority(Subresource, ""), "u=1, i");
    assert_eq!(priority(EventSource, ""), "u=1, i");
    assert_eq!(priority(Preflight, ""), "u=1, i");
}
