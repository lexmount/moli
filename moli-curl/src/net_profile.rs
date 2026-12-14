//! Opt-in network profiles: how Moli's TLS ClientHello, HTTP/2 connection
//! preface and request header order look on the wire.
//!
//! `Default` leaves libcurl/AWS-LC untouched. `Chrome` imitates Google Chrome.
//! Every value that has to be refreshed when Chrome changes lives in
//! [`chrome`]; the reference capture is Chrome 158.0.8127.109 on tls.peet.ws.

mod headers;
mod tls;

use std::{fmt, str::FromStr};

use anyhow::Result;
use curl::easy::{Easy2, Handler};

/// Selects the wire fingerprint of HTTP(S) and WebSocket transports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum NetProfile {
    /// libcurl and AWS-LC defaults, unchanged.
    #[default]
    Default,
    /// Chrome's TLS ClientHello, HTTP/2 preface and request header order.
    Chrome,
}

impl NetProfile {
    pub const ALL: [Self; 2] = [Self::Default, Self::Chrome];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Chrome => "chrome",
        }
    }
}

impl fmt::Display for NetProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug)]
pub struct UnknownNetProfile {
    pub actual: String,
}

impl fmt::Display for UnknownNetProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "unknown network profile `{}`; expected one of: default, chrome",
            self.actual
        )
    }
}

impl std::error::Error for UnknownNetProfile {}

impl FromStr for NetProfile {
    type Err = UnknownNetProfile;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|profile| profile.as_str() == value)
            .ok_or_else(|| UnknownNetProfile {
                actual: value.to_owned(),
            })
    }
}

/// Install the profile on a fresh handle: TLS ClientHello settings, and for
/// `Chrome` also the bundled libcurl's HTTP/2 framing switch.
///
/// The SSL_CTX callback also runs for HTTPS-proxy handshakes, as Chrome uses
/// one TLS stack for proxies and origins. The default profile sets nothing.
///
/// The HTTP/2 switch is process-wide (vendor/curl-sys-0.4.91/
/// moli_http2_profile.c): once a Chrome-profile handle exists, every HTTP/2
/// connection in the process uses Chrome's SETTINGS, windows, pseudo-header
/// order and HEADERS priority. Moli selects one profile per process.
pub(crate) fn configure<H: Handler>(easy: &mut Easy2<H>, profile: NetProfile) -> Result<()> {
    match profile {
        NetProfile::Default => Ok(()),
        NetProfile::Chrome => {
            enable_chrome_http2();
            tls::install_chrome_ssl_ctx_callback(easy)
        }
    }
}

unsafe extern "C" {
    /// Defined by the patched lib/http2.c of the vendored curl-sys.
    fn curl_moli_set_http2_chrome_profile(enabled: std::ffi::c_int);
}

fn enable_chrome_http2() {
    static ENABLED: std::sync::Once = std::sync::Once::new();
    // SAFETY: the setter only stores an int atomically.
    ENABLED.call_once(|| unsafe { curl_moli_set_http2_chrome_profile(1) });
}

/// Chrome reference values. Refresh all of them together from a capture of
/// the Chrome version Moli's default User-Agent claims.
pub mod chrome {
    use std::ffi::CStr;

    pub use super::headers::{
        ACCEPT_ENCODING_ORDER, CONNECTION, ChromeRequestKind, order_request_headers, priority,
    };

    /// TLS 1.2 cipher suites in Chrome's order; AWS-LC already orders the
    /// fixed TLS 1.3 suites 1301, 1302, 1303 as Chrome does.
    pub const TLS12_CIPHERS: &CStr = c"ECDHE-ECDSA-AES128-GCM-SHA256:ECDHE-RSA-AES128-GCM-SHA256:\
        ECDHE-ECDSA-AES256-GCM-SHA384:ECDHE-RSA-AES256-GCM-SHA384:\
        ECDHE-ECDSA-CHACHA20-POLY1305:ECDHE-RSA-CHACHA20-POLY1305:\
        ECDHE-RSA-AES128-SHA:ECDHE-RSA-AES256-SHA:\
        AES128-GCM-SHA256:AES256-GCM-SHA384:AES128-SHA:AES256-SHA";

    /// supported_groups; AWS-LC sends key shares for the first two.
    pub const GROUPS: &CStr = c"X25519MLKEM768:X25519:P-256:P-384";

    /// signature_algorithms in Chrome's order (ML-DSA-44/65/87 first).
    pub const SIGNATURE_ALGORITHMS: [u16; 11] = [
        0x0904, 0x0905, 0x0906, 0x0403, 0x0804, 0x0401, 0x0503, 0x0805, 0x0501, 0x0806, 0x0601,
    ];

    /// compress_certificate algorithm: brotli.
    pub const CERT_COMPRESSION_BROTLI: u16 = 2;

    /// ALPN protocol for which Chrome offers ALPS (new codepoint 17613).
    pub const ALPS_PROTOCOL: &[u8] = b"h2";

    /// HTTP/2 SETTINGS in Chrome's order: HEADER_TABLE_SIZE, ENABLE_PUSH,
    /// INITIAL_WINDOW_SIZE, MAX_HEADER_LIST_SIZE. Also Chrome's ALPS value.
    pub const H2_SETTINGS: [(u16, u32); 4] = [(1, 65_536), (2, 0), (4, 6_291_456), (6, 262_144)];

    /// SETTINGS entries serialized as in a SETTINGS frame payload.
    pub fn h2_settings_payload() -> Vec<u8> {
        H2_SETTINGS
            .iter()
            .flat_map(|(id, value)| id.to_be_bytes().into_iter().chain(value.to_be_bytes()))
            .collect()
    }
}
