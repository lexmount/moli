//! Wire fingerprints of the fetch transport, recorded offline.
//!
//! `default_*` tests pin what Moli sends today, so the opt-in Chrome network
//! profile cannot silently change the default ClientHello, HTTP/2 preface or
//! header order.

use super::wire_recorder::{ConnectionRecord, WireRecorder};
use super::*;

pub(super) const DEADLINE: Duration = Duration::from_secs(10);

pub(super) async fn record_one(
    config: FetchConfig,
    request: impl FnOnce(&str) -> Result<Request>,
    alpn: &[&[u8]],
) -> Result<ConnectionRecord> {
    let recorder = WireRecorder::start(alpn).await?;
    let request = request(&recorder.url("/wire"))?;
    let client = FetchClient::new(&config, new_shared_browser_cookie_store());
    let response = tokio::time::timeout(DEADLINE, client.fetch(request)).await??;
    assert_eq!(response.status, 200);
    assert_eq!(response.body_text(), "ok");
    recorder.only_record()
}

pub(super) fn insecure_config() -> FetchConfig {
    let mut config = FetchConfig::default();
    config.set_tls_verify_host(false);
    config
}

pub(super) fn navigation(url: &str) -> Result<Request> {
    Ok(Request::get(url)?.with_top_level_navigation_cookie_context())
}

/// Moli v1.1.31 / curl 8.23 / AWS-LC 0.46 ClientHello. Matches the
/// tls.peet.ws capture of Moli 1.1.22 except for SNI-derived fields.
pub(super) const DEFAULT_JA4_R: &str = "t13d2010h2_002f,0035,003c,009c,009d,1301,1302,1303,c009,c00a,c013,c014,c027,c028,c02b,c02c,c02f,c030,cca8,cca9_000a,000b,000d,0017,002b,002d,0033,ff01_0403,0804,0401,0503,0805,0501,0603,0806,0601,0904,0905,0906,0201";
const DEFAULT_EXTENSION_ORDER: [u16; 10] = [0, 23, 65281, 10, 11, 16, 13, 51, 45, 43];
pub(super) const DEFAULT_AKAMAI: &str = "3:100;4:65536;2:0|1048510465|0|m,s,a,p";

#[tokio::test]
async fn default_profile_client_hello_is_unchanged() -> Result<()> {
    let record = record_one(insecure_config(), navigation, &[b"h2", b"http/1.1"]).await?;
    let hello = &record.client_hello;
    assert_eq!(hello.ja4_r(), DEFAULT_JA4_R);
    assert_eq!(hello.ja4(), "t13d2010h2_a8347f2c98c8_08b0b9cb7c24");
    assert_eq!(hello.extensions, DEFAULT_EXTENSION_ORDER);
    assert!(
        !hello
            .ciphers
            .iter()
            .copied()
            .any(super::wire_recorder::tls::is_grease)
    );
    assert_eq!(hello.supported_groups, [4588, 4587, 4589, 29, 23, 24]);
    assert_eq!(hello.key_share_groups, [4588, 29]);
    assert_eq!(hello.supported_versions, [0x0304, 0x0303]);
    assert_eq!(hello.alpn, ["h2", "http/1.1"]);
    assert_eq!(hello.server_name.as_deref(), Some("localhost"));
    Ok(())
}

#[tokio::test]
async fn default_profile_http2_preface_is_unchanged() -> Result<()> {
    let record = record_one(insecure_config(), navigation, &[b"h2", b"http/1.1"]).await?;
    assert_eq!(record.alpn.as_deref(), Some(b"h2".as_slice()));
    let h2 = record.h2.context("expected an HTTP/2 preface")?;
    assert_eq!(h2.akamai(), DEFAULT_AKAMAI);
    assert_eq!(
        h2.headers_flags,
        super::wire_recorder::h2::FLAG_END_STREAM | super::wire_recorder::h2::FLAG_END_HEADERS
    );
    assert_eq!(h2.headers_priority, None);
    assert_eq!(
        h2.pseudo_order(),
        [":method", ":scheme", ":authority", ":path"]
    );
    Ok(())
}

#[tokio::test]
async fn default_profile_navigation_header_order_is_unchanged() -> Result<()> {
    let record = record_one(insecure_config(), navigation, &[b"h2", b"http/1.1"]).await?;
    let h2 = record.h2.context("expected an HTTP/2 preface")?;
    assert_eq!(
        h2.header_names(),
        [
            "user-agent",
            "accept",
            "accept-encoding",
            "accept-language",
            "upgrade-insecure-requests",
            "sec-fetch-mode",
            "sec-fetch-dest",
            "sec-fetch-site",
            "sec-fetch-user",
            "sec-ch-ua",
            "sec-ch-ua-mobile",
            "sec-ch-ua-platform",
        ]
    );
    assert_eq!(h2.header("accept-encoding"), Some("deflate, gzip, br"));
    assert_eq!(h2.header("priority"), None);
    Ok(())
}

#[tokio::test]
async fn default_profile_http11_header_order_is_unchanged() -> Result<()> {
    let record = record_one(insecure_config(), navigation, &[b"http/1.1"]).await?;
    let fields = record
        .http1_fields
        .context("expected an HTTP/1.1 request")?;
    let names: Vec<_> = fields.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        [
            "Host",
            "User-Agent",
            "Accept",
            "Accept-Encoding",
            "Accept-Language",
            "Upgrade-Insecure-Requests",
            "Sec-Fetch-Mode",
            "Sec-Fetch-Dest",
            "Sec-Fetch-Site",
            "Sec-Fetch-User",
            "Sec-CH-UA",
            "Sec-CH-UA-Mobile",
            "Sec-CH-UA-Platform",
        ]
    );
    Ok(())
}

/// Google Chrome 158.0.8127.109 (macOS, headless) on tls.peet.ws, 2026-12-13.
/// Hand-copied from the capture; independent of Moli's profile constants.
mod chrome_capture {
    pub(super) const JA4: &str = "t13d1517h2_8daaf6152771_cb7bf5808d99";
    pub(super) const JA4_R: &str = "t13d1517h2_002f,0035,009c,009d,1301,1302,1303,c013,c014,c02b,c02c,c02f,c030,cca8,cca9_0005,000a,000b,000d,0012,0017,001b,0023,002b,002d,0033,44cd,ca34,fe0d,ff01_0904,0905,0906,0403,0804,0401,0503,0805,0501,0806,0601";
    pub(super) const CIPHERS: [u16; 16] = [
        0x2a2a, 0x1301, 0x1302, 0x1303, 0xc02b, 0xc02f, 0xc02c, 0xc030, 0xcca9, 0xcca8, 0xc013,
        0xc014, 0x009c, 0x009d, 0x002f, 0x0035,
    ];
    /// One permutation; Chrome shuffles all but GREASE per connection.
    pub(super) const EXTENSIONS: [u16; 19] = [
        0xdada, 16, 51764, 11, 13, 65281, 65037, 43, 5, 51, 18, 23, 0, 17613, 27, 35, 10, 45,
        0xcaca,
    ];
    pub(super) const SUPPORTED_GROUPS: [u16; 5] = [0xfafa, 4588, 29, 23, 24];
    pub(super) const KEY_SHARE_GROUPS: [u16; 3] = [0xfafa, 4588, 29];
    pub(super) const SIGNATURE_ALGORITHMS: [u16; 11] = [
        0x0904, 0x0905, 0x0906, 0x0403, 0x0804, 0x0401, 0x0503, 0x0805, 0x0501, 0x0806, 0x0601,
    ];
    pub(super) const SUPPORTED_VERSIONS: [u16; 3] = [0x8a8a, 0x0304, 0x0303];
    pub(super) const ALPN: [&str; 2] = ["h2", "http/1.1"];
    pub(super) const AKAMAI: &str = "1:65536;2:0;4:6291456;6:262144|15663105|0|m,a,s,p";
    /// HEADERS flags EndStream|EndHeaders|Priority; exclusive, stream 0, weight 256.
    pub(super) const HEADERS_FLAGS: u8 = 0x25;
    /// Chrome's ClientHello extension that AWS-LC has no API to emit.
    pub(super) const TRUST_ANCHORS: u16 = 51764;
}

#[test]
fn recorder_ja4_matches_tls_peet_for_the_chrome_capture() {
    let hello = super::wire_recorder::ClientHello {
        ciphers: chrome_capture::CIPHERS.to_vec(),
        extensions: chrome_capture::EXTENSIONS.to_vec(),
        supported_groups: chrome_capture::SUPPORTED_GROUPS.to_vec(),
        key_share_groups: chrome_capture::KEY_SHARE_GROUPS.to_vec(),
        // tls.peet.ws lists the BoringSSL sigalg GREASE value first.
        signature_algorithms: std::iter::once(0xcaca)
            .chain(chrome_capture::SIGNATURE_ALGORITHMS)
            .collect(),
        supported_versions: chrome_capture::SUPPORTED_VERSIONS.to_vec(),
        alpn: vec!["h2".to_owned(), "http/1.1".to_owned()],
        ..Default::default()
    };
    assert_eq!(hello.ja4_r(), chrome_capture::JA4_R);
    assert_eq!(hello.ja4(), chrome_capture::JA4);
}

pub(super) fn chrome_config() -> FetchConfig {
    let mut config = insecure_config();
    config.set_net_profile(crate::NetProfile::Chrome);
    config
}

/// Chrome's JA4_r without the one extension AWS-LC cannot send.
fn chrome_ja4_r_without_trust_anchors() -> String {
    chrome_capture::JA4_R
        .replace("t13d1517", "t13d1516")
        .replace(&format!(",{:04x}", chrome_capture::TRUST_ANCHORS), "")
}

fn non_grease(values: &[u16]) -> Vec<u16> {
    values
        .iter()
        .copied()
        .filter(|value| !super::wire_recorder::tls::is_grease(*value))
        .collect()
}

fn sorted(mut values: Vec<u16>) -> Vec<u16> {
    values.sort_unstable();
    values
}

#[tokio::test]
async fn chrome_profile_client_hello_matches_chrome_capture() -> Result<()> {
    use super::wire_recorder::tls::is_grease;

    let record = record_one(chrome_config(), navigation, &[b"h2", b"http/1.1"]).await?;
    let hello = &record.client_hello;
    assert_eq!(hello.ja4_r(), chrome_ja4_r_without_trust_anchors());
    assert_eq!(
        non_grease(&hello.ciphers),
        non_grease(&chrome_capture::CIPHERS)
    );
    assert!(
        is_grease(hello.ciphers[0]),
        "cipher GREASE leads: {:?}",
        hello.ciphers
    );
    let mut expected_extensions = non_grease(&chrome_capture::EXTENSIONS);
    expected_extensions.retain(|extension| *extension != chrome_capture::TRUST_ANCHORS);
    assert_eq!(
        sorted(non_grease(&hello.extensions)),
        sorted(expected_extensions)
    );
    assert_eq!(
        hello
            .extensions
            .iter()
            .filter(|value| is_grease(**value))
            .count(),
        2,
        "two GREASE extensions: {:?}",
        hello.extensions
    );
    assert_eq!(
        non_grease(&hello.supported_groups),
        non_grease(&chrome_capture::SUPPORTED_GROUPS)
    );
    assert!(is_grease(hello.supported_groups[0]));
    assert_eq!(
        non_grease(&hello.key_share_groups),
        non_grease(&chrome_capture::KEY_SHARE_GROUPS)
    );
    assert!(is_grease(hello.key_share_groups[0]));
    assert_eq!(
        hello.signature_algorithms,
        chrome_capture::SIGNATURE_ALGORITHMS
    );
    assert_eq!(
        non_grease(&hello.supported_versions),
        non_grease(&chrome_capture::SUPPORTED_VERSIONS)
    );
    assert!(is_grease(hello.supported_versions[0]));
    assert_eq!(hello.alpn, chrome_capture::ALPN);
    assert_eq!(hello.alps, ["h2"]);
    assert_eq!(hello.cert_compression, [2]);
    Ok(())
}

#[tokio::test]
async fn chrome_profile_permutes_extensions_per_connection() -> Result<()> {
    let first = record_one(chrome_config(), navigation, &[b"h2", b"http/1.1"]).await?;
    let second = record_one(chrome_config(), navigation, &[b"h2", b"http/1.1"]).await?;
    let (first, second) = (
        non_grease(&first.client_hello.extensions),
        non_grease(&second.client_hello.extensions),
    );
    assert_eq!(sorted(first.clone()), sorted(second.clone()));
    // 16! orders: two fresh connections repeating one is a defect, not luck.
    assert_ne!(
        first, second,
        "extension order must be permuted per connection"
    );
    Ok(())
}

#[tokio::test]
async fn chrome_profile_http2_preface_matches_chrome_capture() -> Result<()> {
    use super::wire_recorder::h2::H2Priority;

    let record = record_one(chrome_config(), navigation, &[b"h2", b"http/1.1"]).await?;
    assert_eq!(record.alpn.as_deref(), Some(b"h2".as_slice()));
    let h2 = record.h2.context("expected an HTTP/2 preface")?;
    assert_eq!(h2.akamai(), chrome_capture::AKAMAI);
    assert_eq!(h2.headers_flags, chrome_capture::HEADERS_FLAGS);
    assert_eq!(
        h2.headers_priority,
        Some(H2Priority {
            exclusive: true,
            depends_on: 0,
            weight: 256,
        })
    );
    Ok(())
}

#[tokio::test]
async fn chrome_profile_http2_keeps_oversized_headers_within_frame_limit() -> Result<()> {
    // '~' has a 13-bit Huffman code, so HPACK sends it literally and the
    // HEADERS frame reaches the 16384-byte default maximum frame size. The
    // PRIORITY rewrite must then leave the frame alone instead of overflowing.
    let record = record_one(
        chrome_config(),
        |url| {
            let mut request = navigation(url)?;
            request
                .request_headers
                .push(("X-Large".to_owned(), vec![b'~'; 16_380]));
            Ok(request)
        },
        &[b"h2"],
    )
    .await?;
    let h2 = record.h2.context("expected an HTTP/2 preface")?;
    assert_eq!(h2.header("x-large").map(str::len), Some(16_380));
    assert_eq!(h2.headers_priority, None);
    Ok(())
}

pub(super) fn subresource(
    metadata: BrowserRequestMetadata,
) -> impl FnOnce(&str) -> Result<Request> {
    move |url| {
        let target = Url::parse(url)?;
        Ok(Request::get(url)?
            .with_initiator_url(&target.join("/creator")?)
            .with_request_origin(moli_url::WebOrigin::from_url(&target))
            .with_request_mode(RequestMode::NoCors)
            .with_browser_request_metadata(metadata))
    }
}

/// Chrome 158 h2 header order recorded offline (local h2 server, 2026-12-14);
/// optional headers Moli does not send for these requests are left out.
#[tokio::test]
async fn chrome_profile_navigation_header_order_matches_chrome() -> Result<()> {
    let record = record_one(chrome_config(), navigation, &[b"h2", b"http/1.1"]).await?;
    let h2 = record.h2.context("expected an HTTP/2 preface")?;
    assert_eq!(
        h2.pseudo_order(),
        [":method", ":authority", ":scheme", ":path"]
    );
    assert_eq!(
        h2.header_names(),
        [
            "sec-ch-ua",
            "sec-ch-ua-mobile",
            "sec-ch-ua-platform",
            "upgrade-insecure-requests",
            "user-agent",
            "accept",
            "sec-fetch-site",
            "sec-fetch-mode",
            "sec-fetch-user",
            "sec-fetch-dest",
            "accept-encoding",
            "accept-language",
            "priority",
        ]
    );
    assert_eq!(h2.header("priority"), Some("u=0, i"));
    // zstd is left out: the bundled libcurl cannot decode it.
    assert_eq!(h2.header("accept-encoding"), Some("gzip, deflate, br"));
    Ok(())
}

#[tokio::test]
async fn chrome_profile_subresource_header_order_matches_chrome() -> Result<()> {
    use super::wire_recorder::h2::H2Priority;

    for (metadata, priority, weight) in [
        (BrowserRequestMetadata::Fetch, "u=1, i", 220),
        (BrowserRequestMetadata::Image, "u=2, i", 183),
    ] {
        let record = record_one(chrome_config(), subresource(metadata), &[b"h2"]).await?;
        let h2 = record.h2.context("expected an HTTP/2 preface")?;
        assert_eq!(
            h2.header_names(),
            [
                "sec-ch-ua-platform",
                "user-agent",
                "sec-ch-ua",
                "sec-ch-ua-mobile",
                "accept",
                "sec-fetch-site",
                "sec-fetch-mode",
                "sec-fetch-dest",
                "referer",
                "accept-encoding",
                "accept-language",
                "priority",
            ],
            "{metadata:?}"
        );
        assert_eq!(h2.header("priority"), Some(priority), "{metadata:?}");
        // A lone stream has no open stream to depend on (chaining is covered
        // by `chrome_profile_chains_open_streams_like_chrome`).
        assert_eq!(
            h2.headers_priority,
            Some(H2Priority {
                exclusive: true,
                depends_on: 0,
                weight,
            }),
            "{metadata:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn chrome_profile_http11_header_order_matches_chrome() -> Result<()> {
    // Chrome 158 over HTTP/1.1 (local recorder): Connection right after Host,
    // and no `priority` field (Chrome sends it on HTTP/2 and HTTP/3 only).
    let record = record_one(chrome_config(), navigation, &[b"http/1.1"]).await?;
    let fields = record
        .http1_fields
        .context("expected an HTTP/1.1 request")?;
    let names: Vec<_> = fields.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        [
            "Host",
            "Connection",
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
        ]
    );
    Ok(())
}
