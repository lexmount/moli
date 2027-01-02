use std::borrow::Cow;
use url::{Host, Position, Url};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TupleOrigin {
    ascii_serialization: String,
    // The Unicode representation only needs separate storage for IDNs.
    unicode_serialization: Option<String>,
}

impl TupleOrigin {
    pub fn ascii_serialization(&self) -> &str {
        &self.ascii_serialization
    }

    pub fn unicode_serialization(&self) -> &str {
        self.unicode_serialization
            .as_deref()
            .unwrap_or(&self.ascii_serialization)
    }
}

#[derive(Clone, Debug)]
pub enum WebOrigin {
    Tuple(TupleOrigin),
    Opaque,
}

impl WebOrigin {
    /// Reads a captured environment origin; `null` remains opaque rather than
    /// being replaced with the environment's URL or its URL-resolution base.
    pub fn from_serialized(origin: &str) -> Self {
        Url::parse(origin).map_or(Self::Opaque, |url| Self::from_url(&url))
    }

    pub fn from_url(url: &Url) -> Self {
        let Some(origin_url) = tuple_origin_url(url) else {
            return Self::Opaque;
        };
        let ascii_serialization = serialize_tuple(&origin_url);
        // Keep rust-url's IDNA handling for domains. IP literals have
        // identical ASCII and Unicode serializations.
        let unicode_serialization = origin_url
            .domain()
            .map(|_| origin_url.origin().unicode_serialization())
            .filter(|s| *s != ascii_serialization);
        Self::Tuple(TupleOrigin {
            ascii_serialization,
            unicode_serialization,
        })
    }

    /// Restore a serialized tuple origin; null and invalid URLs remain opaque.
    pub fn from_ascii_serialization(serialized: &str) -> Self {
        Url::parse(serialized)
            .ok()
            .map_or(Self::Opaque, |url| Self::from_url(&url))
    }

    /// Compare a URL using origin semantics, including opaque-origin isolation.
    pub fn same_origin_url(&self, url: &Url) -> bool {
        let Self::Tuple(origin) = self else {
            return false;
        };
        let Some(url) = tuple_origin_url(url) else {
            return false;
        };
        let (prefix, authority) = tuple_parts(&url);
        origin.ascii_serialization().strip_prefix(prefix) == Some(authority)
    }

    pub fn is_opaque(&self) -> bool {
        matches!(self, Self::Opaque)
    }

    pub fn ascii_serialization(&self) -> &str {
        match self {
            Self::Tuple(origin) => origin.ascii_serialization(),
            Self::Opaque => "null",
        }
    }

    pub fn unicode_serialization(&self) -> &str {
        match self {
            Self::Tuple(origin) => origin.unicode_serialization(),
            Self::Opaque => "null",
        }
    }

    pub fn same_origin(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Tuple(left), Self::Tuple(right)) => left == right,
            _ => false,
        }
    }
}

impl From<&Url> for WebOrigin {
    fn from(url: &Url) -> Self {
        Self::from_url(url)
    }
}

impl From<&WebOrigin> for WebOrigin {
    fn from(origin: &WebOrigin) -> Self {
        origin.clone()
    }
}

pub fn tuple_origin_url(url: &Url) -> Option<Cow<'_, Url>> {
    let origin_url = if url.scheme() == "blob" {
        let inner = Url::parse(url.path()).ok()?;
        // rust-url derives blob origins from any parseable path URL, while the
        // URL Standard limits this fallback to these three schemes.
        if !matches!(inner.scheme(), "http" | "https" | "file") {
            return None;
        }
        Cow::Owned(inner)
    } else {
        Cow::Borrowed(url)
    };
    matches!(origin_url.scheme(), "ftp" | "http" | "https" | "ws" | "wss").then_some(origin_url)
}

// Only called for tuple URLs. Url already canonicalized the scheme,
// host (including IPv6 brackets) and port, omitting the default port.
// Split at the credential boundaries so no userinfo can enter an origin.
fn tuple_parts(url: &Url) -> (&str, &str) {
    (
        &url[..Position::BeforeUsername],
        &url[Position::BeforeHost..Position::AfterPort],
    )
}

fn serialize_tuple(url: &Url) -> String {
    let (prefix, authority) = tuple_parts(url);
    let mut out = String::with_capacity(prefix.len() + authority.len());
    out.push_str(prefix);
    out.push_str(authority);
    out
}

pub fn origin_ascii_serialization(url: &Url) -> String {
    tuple_origin_url(url).map_or_else(|| "null".to_owned(), |url| serialize_tuple(&url))
}

pub fn origin_unicode_serialization(url: &Url) -> String {
    tuple_origin_url(url).map_or_else(
        || "null".to_owned(),
        |url| url.origin().unicode_serialization(),
    )
}

pub fn is_opaque_origin(url: &Url) -> bool {
    tuple_origin_url(url).is_none()
}

pub fn same_origin(left: &Url, right: &Url) -> bool {
    let Some(left) = tuple_origin_url(left) else {
        return false;
    };
    let Some(right) = tuple_origin_url(right) else {
        return false;
    };
    tuple_parts(&left) == tuple_parts(&right)
}

pub fn parsed_same_origin(left: &str, right: &str) -> bool {
    let (Ok(left), Ok(right)) = (Url::parse(left), Url::parse(right)) else {
        return false;
    };
    same_origin(&left, &right)
}

pub fn is_about_blank(url: &Url) -> bool {
    url.scheme() == "about" && url.path().eq_ignore_ascii_case("blank")
}

pub fn is_about_srcdoc(url: &Url) -> bool {
    url.scheme() == "about"
        && url.path() == "srcdoc"
        && url.query().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.host().is_none()
}

pub fn is_potentially_trustworthy_url(url: &Url) -> bool {
    if url.scheme() == "blob" {
        return tuple_origin_url(url)
            .is_some_and(|origin_url| is_potentially_trustworthy_url(&origin_url));
    }
    match url.scheme() {
        "https" | "wss" | "file" => true,
        "http" | "ws" => url.host().is_some_and(is_potentially_trustworthy_host),
        _ => false,
    }
}

fn is_potentially_trustworthy_host(host: Host<&str>) -> bool {
    match host {
        Host::Domain(domain) => {
            let domain = domain.trim_end_matches('.');
            domain.eq_ignore_ascii_case("localhost")
                || domain.to_ascii_lowercase().ends_with(".localhost")
        }
        Host::Ipv4(ip) => ip.is_loopback(),
        Host::Ipv6(ip) => ip.is_loopback(),
    }
}

pub fn origin_ascii_serialization_with_about_blank_inheritance(
    url: &Url,
    inherited_origin: &str,
) -> String {
    if is_about_blank(url) {
        inherited_origin.to_owned()
    } else {
        origin_ascii_serialization(url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn about_srcdoc_matches_fragments_but_not_queries_or_authorities() {
        for input in ["about:srcdoc", "ABOUT:srcdoc", "about:srcdoc#section"] {
            assert!(is_about_srcdoc(&url(input)), "{input}");
        }
        for input in [
            "about:srcdoc?",
            "about:srcdoc?query#section",
            "about:SRCDOC",
            "about:/srcdoc",
            "about://host/srcdoc",
            "about://user:password@host/srcdoc",
            "about:blank#srcdoc",
            "https://example.test/srcdoc",
        ] {
            assert!(!is_about_srcdoc(&url(input)), "{input}");
        }
    }

    fn url(input: &str) -> Url {
        Url::parse(input).unwrap()
    }

    #[test]
    fn borrowed_tuple_parts_match_the_url_origin() {
        // Compare to rust-url, keeping our narrower blob path fallback.
        fn reference(input: &Url) -> Option<url::Origin> {
            let origin = if input.scheme() == "blob" {
                let inner = Url::parse(input.path()).ok()?;
                if !matches!(inner.scheme(), "http" | "https" | "file") {
                    return None;
                }
                inner.origin()
            } else {
                input.origin()
            };
            origin.is_tuple().then_some(origin)
        }
        let mut urls = [
            "file:///home",
            "file://example.test/path",
            "custom://example.test",
            "data:,x",
            "about:blank",
            "blob:null/id",
            "blob:blob:https://example.test/path",
        ]
        .map(url)
        .to_vec();
        for (scheme, default) in [
            ("http", 80),
            ("https", 443),
            ("ws", 80),
            ("wss", 443),
            ("ftp", 21),
        ] {
            for host in [
                "EXAMPLE.test",
                "example.test.",
                "é.test",
                "xn--9ca.test",
                "0x7f.1",
                "[::1]",
                "[::ffff:192.0.2.128]",
            ] {
                let bare = url(&format!("{scheme}://{host}/"));
                urls.push(url(&format!("blob:{bare}id")));
                urls.push(bare);
                urls.push(url(&format!(
                    "{scheme}://us%40er:pwd@{host}:{default}/a?b#c"
                )));
                urls.push(url(&format!("{scheme}://u@{host}:0/b")));
                urls.push(url(&format!("{scheme}://{host}:65535/")));
            }
        }
        let mut changed = url("https://name:pass@%65xample.test:80/");
        changed.set_scheme("http").unwrap();
        urls.push(changed);
        let expected: Vec<_> = urls.iter().map(reference).collect();
        for (left, a) in urls.iter().zip(&expected) {
            let ascii = a
                .as_ref()
                .map_or_else(|| "null".into(), url::Origin::ascii_serialization);
            let unicode = a
                .as_ref()
                .map_or_else(|| "null".into(), url::Origin::unicode_serialization);
            let captured = WebOrigin::from_url(left);
            assert_eq!(captured.ascii_serialization(), ascii, "{left}");
            assert_eq!(captured.unicode_serialization(), unicode, "{left}");
            assert_eq!(origin_ascii_serialization(left), ascii, "{left}");
            assert_eq!(origin_unicode_serialization(left), unicode, "{left}");
            assert_eq!(is_opaque_origin(left), a.is_none(), "{left}");
            for (right, b) in urls.iter().zip(&expected) {
                let matches = a.is_some() && a == b;
                assert_eq!(same_origin(left, right), matches, "{left} and {right}");
                assert_eq!(
                    captured.same_origin_url(right),
                    matches,
                    "{left} and {right}"
                );
                assert_eq!(
                    captured.same_origin(&WebOrigin::from_url(right)),
                    matches,
                    "{left} and {right}"
                );
            }
        }
    }

    #[test]
    fn tuple_origin_serializes_default_and_explicit_ports() {
        assert_eq!(
            origin_ascii_serialization(&url("https://example.test:443/path")),
            "https://example.test"
        );
        assert_eq!(
            origin_ascii_serialization(&url("https://example.test:444/path")),
            "https://example.test:444"
        );
    }

    #[test]
    fn opaque_origins_serialize_to_null_but_are_not_same_origin() {
        let left = url("data:text/html,a");
        let right = url("data:text/html,a");

        assert!(is_opaque_origin(&left));
        assert_eq!(origin_ascii_serialization(&left), "null");
        assert!(!same_origin(&left, &right));
    }

    #[test]
    fn same_origin_requires_tuple_match() {
        assert!(same_origin(
            &url("https://example.test/a"),
            &url("https://example.test/b")
        ));
        assert!(!same_origin(
            &url("https://example.test/a"),
            &url("http://example.test/a")
        ));
        assert!(!same_origin(
            &url("https://example.test/a"),
            &url("https://other.test/a")
        ));
    }

    #[test]
    fn blob_url_path_fallback_only_accepts_http_https_and_file_schemes() {
        let blob = url("blob:https://example.test/object-1");

        assert_eq!(origin_ascii_serialization(&blob), "https://example.test");
        assert!(same_origin(&blob, &url("https://example.test/path")));
        assert!(!same_origin(&blob, &url("https://other.test/path")));
        for input in [
            "blob:null/object-1",
            "blob:blob:https://example.test/object-1",
            "blob:ftp://example.test/object-1",
            "blob:ws://example.test/object-1",
            "blob:wss://example.test/object-1",
        ] {
            let blob = url(input);
            assert!(tuple_origin_url(&blob).is_none(), "{input}");
            assert!(is_opaque_origin(&blob), "{input}");
            assert_eq!(origin_ascii_serialization(&blob), "null", "{input}");
        }
    }

    #[test]
    fn about_blank_can_inherit_a_creator_origin_at_call_sites() {
        assert!(is_about_blank(&url("about:blank")));
        assert!(is_about_blank(&url("about:blank#section")));
        assert!(is_about_blank(&url("about:blank?query")));
        assert!(is_about_blank(&url("about:BLANK")));
        assert!(is_about_blank(&url("about:Blank?query#section")));
        assert!(is_about_blank(&url("ABOUT:bLaNk")));
        assert!(!is_about_blank(&url("about:blank-page")));

        assert_eq!(
            origin_ascii_serialization_with_about_blank_inheritance(
                &url("about:blank"),
                "https://creator.test"
            ),
            "https://creator.test"
        );
        assert_eq!(
            origin_ascii_serialization_with_about_blank_inheritance(
                &url("about:blank#fragment"),
                "https://creator.test"
            ),
            "https://creator.test"
        );
        assert_eq!(
            origin_ascii_serialization_with_about_blank_inheritance(
                &url("about:blank?query"),
                "https://creator.test"
            ),
            "https://creator.test"
        );
        assert_eq!(
            origin_ascii_serialization_with_about_blank_inheritance(
                &url("data:text/html,a"),
                "https://creator.test"
            ),
            "null"
        );
    }

    #[test]
    fn potentially_trustworthy_urls_cover_secure_and_loopback_origins() {
        assert!(is_potentially_trustworthy_url(&url(
            "https://example.test/"
        )));
        assert!(is_potentially_trustworthy_url(&url(
            "wss://example.test/ws"
        )));
        assert!(is_potentially_trustworthy_url(&url("file:///tmp/a.html")));
        assert!(is_potentially_trustworthy_url(&url("http://localhost/")));
        assert!(is_potentially_trustworthy_url(&url(
            "http://app.localhost/"
        )));
        assert!(is_potentially_trustworthy_url(&url("http://127.0.0.1/")));
        assert!(is_potentially_trustworthy_url(&url("http://[::1]/")));
        assert!(is_potentially_trustworthy_url(&url(
            "blob:https://example.test/object-1"
        )));
        assert!(is_potentially_trustworthy_url(&url(
            "blob:http://localhost/object-1"
        )));
        assert!(!is_potentially_trustworthy_url(&url(
            "http://example.test/"
        )));
        assert!(!is_potentially_trustworthy_url(&url(
            "ws://example.test/ws"
        )));
        assert!(!is_potentially_trustworthy_url(&url(
            "data:text/html,hello"
        )));
        assert!(!is_potentially_trustworthy_url(&url(
            "blob:http://example.test/object-1"
        )));
        assert!(!is_potentially_trustworthy_url(&url(
            "blob:data:text/html,hello"
        )));
    }

    #[test]
    fn web_origin_compares_directly_with_urls() {
        let origin = WebOrigin::from_url(&url("https://example.test/document"));

        assert!(origin.same_origin_url(&url("https://example.test/resource")));
        assert!(!origin.same_origin_url(&url("https://other.test/resource")));
        assert!(!WebOrigin::Opaque.same_origin_url(&url("https://example.test/resource")));
    }

    #[test]
    fn web_origin_rehydrates_tuple_serializations_and_keeps_null_opaque() {
        assert!(
            WebOrigin::from_ascii_serialization("https://example.test:8443")
                .same_origin(&WebOrigin::from_url(&url("https://example.test:8443/path")))
        );
        for input in ["null", "not an origin", "data:text/plain,opaque"] {
            let opaque = WebOrigin::from_ascii_serialization(input);
            assert!(opaque.is_opaque());
            assert!(!opaque.same_origin(&WebOrigin::Opaque));
        }
    }
}
