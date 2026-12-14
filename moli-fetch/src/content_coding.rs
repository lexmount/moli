fn supported_content_codings() -> impl Iterator<Item = &'static str> {
    let version = curl::Version::get();
    [
        ("deflate", version.feature_libz()),
        ("gzip", version.feature_libz()),
        ("br", version.feature_brotli()),
        ("zstd", version.feature_zstd()),
    ]
    .into_iter()
    .filter_map(|(coding, supported)| supported.then_some(coding))
}

/// Accept-Encoding for `profile`, listing only codings this libcurl build
/// decodes: libcurl's order by default, Chrome's order for the Chrome profile.
pub(crate) fn accept_encoding_for(profile: moli_curl::NetProfile) -> String {
    match profile {
        moli_curl::NetProfile::Default => default_accept_encoding(),
        moli_curl::NetProfile::Chrome => {
            let supported: Vec<_> = supported_content_codings().collect();
            let value = moli_curl::net_profile::chrome::ACCEPT_ENCODING_ORDER
                .iter()
                .filter(|coding| supported.contains(coding))
                .copied()
                .collect::<Vec<_>>()
                .join(", ");
            if value.is_empty() {
                "identity".to_owned()
            } else {
                value
            }
        }
    }
}

/// Choose the browser's header before cache lookup and transport setup so
/// negotiation and Vary matching use the same actual value.
pub(crate) fn default_accept_encoding() -> String {
    let value = supported_content_codings().collect::<Vec<_>>().join(", ");
    if value.is_empty() {
        "identity".to_owned()
    } else {
        value
    }
}
