//! Chrome network profile against Chromium 158 captures recorded offline
//! (`scripts/net-profile-chromium-differential.py`, local recorder servers).
//! Expected lists are Chromium's, minus fields Moli does not send for the
//! request built here (cookies, `zstd`, `image/jxl`).

use moli_curl::websocket::{CurlWebSocketEvent, CurlWebSocketRequest};

use super::net_profile::{
    DEADLINE, DEFAULT_AKAMAI, DEFAULT_JA4_R, chrome_config, insecure_config, navigation,
    record_one, subresource,
};
use super::wire_recorder::{WireRecorder, h2::H2Priority, streams::StreamRecorder};
use super::*;

fn form_post_navigation(url: &str) -> Result<Request> {
    let target = Url::parse(url)?;
    Ok(Request::new(
        "POST",
        url,
        Some("a=1".to_owned()),
        vec![(
            "Content-Type".to_owned(),
            "application/x-www-form-urlencoded".to_owned(),
        )],
    )?
    // The cookie context does not imply the request mode.
    .with_request_mode(RequestMode::Navigate)
    .with_top_level_navigation_cookie_context()
    .with_initiator_url(&target.join("/")?)
    .with_request_origin(moli_url::WebOrigin::from_url(&target)))
}

#[tokio::test]
async fn chrome_profile_form_post_navigation_matches_chrome() -> Result<()> {
    let record = record_one(chrome_config(), form_post_navigation, &[b"h2"]).await?;
    let h2 = record.h2.context("expected an HTTP/2 preface")?;
    assert_eq!(
        h2.header_names(),
        [
            "content-length",
            "cache-control",
            "sec-ch-ua",
            "sec-ch-ua-mobile",
            "sec-ch-ua-platform",
            "upgrade-insecure-requests",
            "content-type",
            "user-agent",
            "origin",
            "accept",
            "sec-fetch-site",
            "sec-fetch-mode",
            // No Sec-Fetch-User: like Chromium's script-submitted form, this
            // request has no user activation.
            "sec-fetch-dest",
            "referer",
            "accept-encoding",
            "accept-language",
            "priority",
        ]
    );
    assert_eq!(h2.header("cache-control"), Some("max-age=0"));
    assert_eq!(h2.header("priority"), Some("u=0, i"));
    Ok(())
}

/// The GET after a form POST's 303 keeps Chrome's `cache-control: max-age=0`
/// and moves the client hints after the fetch metadata.
#[tokio::test]
async fn chrome_profile_post_redirect_follow_up_matches_chrome() -> Result<()> {
    let record = record_one(
        chrome_config(),
        |url| {
            let mut request = form_post_navigation(&url.replace("/wire", "/form"))?;
            request.follow_redirect(crate::RedirectInfo {
                source: crate::RedirectSource::Network,
                from_url: request.url.clone(),
                to_url: Url::parse(url)?,
                status: 303,
                headers: vec![("location".to_owned(), b"/wire".to_vec())],
                network_extra_info_available: true,
                request_extra_info: None,
                dispatched_request: None,
                response_extra_info: None,
                redirect_has_extra_info: false,
                request_cookie_report: None,
                cookie_set_reports: Vec::new(),
                from_cache: false,
                network_metadata: Default::default(),
            })?;
            Ok(request)
        },
        &[b"h2"],
    )
    .await?;
    let h2 = record.h2.context("expected an HTTP/2 preface")?;
    assert_eq!(h2.pseudo_order()[0], ":method");
    assert_eq!(
        h2.header_names(),
        [
            "cache-control",
            "upgrade-insecure-requests",
            "user-agent",
            "accept",
            "sec-fetch-site",
            "sec-fetch-mode",
            "sec-fetch-dest",
            "sec-ch-ua",
            "sec-ch-ua-mobile",
            "sec-ch-ua-platform",
            "referer",
            "accept-encoding",
            "accept-language",
            "priority",
        ]
    );
    assert_eq!(h2.header("cache-control"), Some("max-age=0"));
    Ok(())
}

#[tokio::test]
async fn chrome_profile_preflight_matches_chrome() -> Result<()> {
    let record = record_one(
        chrome_config(),
        |url| {
            let creator = Url::parse("https://127.0.0.1/")?;
            Ok(Request::new(
                "OPTIONS",
                url,
                None,
                vec![
                    ("Accept".to_owned(), "*/*".to_owned()),
                    (
                        "Access-Control-Request-Method".to_owned(),
                        "POST".to_owned(),
                    ),
                    (
                        "Access-Control-Request-Headers".to_owned(),
                        "content-type".to_owned(),
                    ),
                ],
            )?
            .with_initiator_url(&creator)
            .with_request_origin(moli_url::WebOrigin::from_url(&creator))
            .with_request_mode(RequestMode::Cors)
            .with_browser_request_metadata(BrowserRequestMetadata::Fetch))
        },
        &[b"h2"],
    )
    .await?;
    let h2 = record.h2.context("expected an HTTP/2 preface")?;
    // No client hints on preflights, and Sec-Fetch-Mode before -Site.
    assert_eq!(
        h2.header_names(),
        [
            "accept",
            "access-control-request-method",
            "access-control-request-headers",
            "origin",
            "user-agent",
            "sec-fetch-mode",
            "sec-fetch-site",
            "sec-fetch-dest",
            "referer",
            "accept-encoding",
            "accept-language",
            "priority",
        ]
    );
    Ok(())
}

/// The profile is per handle, not per process: with Chrome-profile handles
/// active in the same process and origin, a default request keeps the pinned
/// default ClientHello and HTTP/2 preface (and the Chrome ones keep theirs).
#[tokio::test]
async fn chrome_profile_is_per_handle_and_keeps_default_pinned() -> Result<()> {
    let recorder = WireRecorder::start(&[b"h2"]).await?;
    let chrome = FetchClient::new(&chrome_config(), new_shared_browser_cookie_store());
    let default = FetchClient::new(&insecure_config(), new_shared_browser_cookie_store());
    for client in [&chrome, &default, &chrome] {
        let response =
            tokio::time::timeout(DEADLINE, client.fetch(navigation(&recorder.url("/wire"))?))
                .await??;
        assert_eq!(response.status, 200);
    }
    let records = recorder.records();
    assert!(
        records.len() >= 2,
        "profiles must not share a connection: {} connection(s)",
        records.len()
    );
    let default_records: Vec<_> = records
        .iter()
        .filter(|record| record.client_hello.ja4_r() == DEFAULT_JA4_R)
        .collect();
    assert_eq!(default_records.len(), 1, "exactly one default connection");
    let h2 = default_records[0].h2.as_ref().context("default h2")?;
    assert_eq!(h2.akamai(), DEFAULT_AKAMAI);
    assert_eq!(h2.headers_priority, None);
    assert_eq!(h2.header("priority"), None);
    for record in records
        .iter()
        .filter(|r| r.client_hello.ja4_r() != DEFAULT_JA4_R)
    {
        let h2 = record.h2.as_ref().context("chrome h2")?;
        assert_eq!(
            h2.akamai(),
            "1:65536;2:0;4:6291456;6:262144|15663105|0|m,a,s,p"
        );
    }
    Ok(())
}

/// Chrome makes a new stream an exclusive child of the newest open stream of
/// the same urgency, else of the nearest more urgent one, with the weight of
/// its own urgency (net/spdy/http2_priority_dependencies.cc).
#[tokio::test]
async fn chrome_profile_chains_open_streams_like_chrome() -> Result<()> {
    let recorder = StreamRecorder::start().await?;
    let client = FetchClient::new(&chrome_config(), new_shared_browser_cookie_store());
    let style = subresource(BrowserRequestMetadata::Style)(&recorder.url("/style.css"))?;
    let script = subresource(BrowserRequestMetadata::Script)(&recorder.url("/app.js"))?;
    let image = subresource(BrowserRequestMetadata::Image)(&recorder.url("/a.png"))?;
    let run = async {
        let first = client.fetch(style);
        let rest = async {
            recorder.wait_for_headers(1).await?;
            let second = client.fetch(script);
            let third = async {
                recorder.wait_for_headers(2).await?;
                client.fetch(image).await
            };
            let answer = async {
                let headers = recorder.wait_for_headers(3).await?;
                for stream in &headers {
                    recorder.answer(stream.stream_id);
                }
                Ok::<_, anyhow::Error>(headers)
            };
            let (second, third, headers) = tokio::join!(second, third, answer);
            Ok::<_, anyhow::Error>((second?, third?, headers?))
        };
        let (first, rest) = tokio::join!(first, rest);
        Ok::<_, anyhow::Error>((first?, rest?))
    };
    let (first, (second, third, headers)) = tokio::time::timeout(DEADLINE, run).await??;
    for response in [&first, &second, &third] {
        assert_eq!(response.status, 200);
    }
    let [style, script, image] = headers[..] else {
        panic!("expected three streams: {headers:?}");
    };
    let priority = |depends_on, weight| {
        Some(H2Priority {
            exclusive: true,
            depends_on,
            weight,
        })
    };
    assert_eq!(style.priority, priority(0, 256), "u=0");
    assert_eq!(script.priority, priority(style.stream_id, 220), "u=1");
    assert_eq!(image.priority, priority(script.stream_id, 183), "u=2, i");
    Ok(())
}

/// Chrome 158 wss handshake: ALPN http/1.1 and this field order. Moli has no
/// permessage-deflate, so Sec-WebSocket-Extensions is not offered.
#[tokio::test]
async fn chrome_profile_websocket_handshake_matches_chrome() -> Result<()> {
    let recorder = WireRecorder::start(&[b"http/1.1"]).await?;
    let client = FetchClient::new(&chrome_config(), new_shared_browser_cookie_store());
    let mut request = CurlWebSocketRequest::new(recorder.url("/ws").replacen("https", "wss", 1));
    request.tls = chrome_config().tls_config().clone();
    request.headers = moli_header_field::HeaderFields::from_utf8(vec![
        ("Origin".to_owned(), "https://localhost".to_owned()),
        (
            "User-Agent".to_owned(),
            "Mozilla/5.0 Chrome/158.0.0.0".to_owned(),
        ),
    ]);
    let mut connection = client.handle().websocket_connector().connect(request)?;
    // The recorder answers 200, so the handshake fails after being recorded.
    let event = tokio::time::timeout(DEADLINE, connection.recv()).await?;
    assert!(
        matches!(
            event,
            Some(
                CurlWebSocketEvent::Handshake { result: Err(_), .. }
                    | CurlWebSocketEvent::Closed { result: Err(_) }
            )
        ),
        "{event:?}"
    );
    let record = recorder.only_record()?;
    assert_eq!(record.client_hello.alpn, ["http/1.1"]);
    assert_eq!(record.client_hello.alps, Vec::<String>::new());
    let fields = record
        .http1_fields
        .context("expected an HTTP/1.1 request")?;
    let names: Vec<_> = fields.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        [
            "Host",
            "Connection",
            "Pragma",
            "Cache-Control",
            "User-Agent",
            "Upgrade",
            "Origin",
            "Sec-WebSocket-Version",
            "Accept-Encoding",
            "Sec-WebSocket-Key",
        ]
    );
    Ok(())
}
