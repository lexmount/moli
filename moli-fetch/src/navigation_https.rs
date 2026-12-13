use url::{Host, Position, Url};

use crate::{InternalRedirectKind, NegotiatedHttpVersion, RedirectInfo, RedirectSource, Request};

const UPGRADE: &[u8] = b"HttpsUpgrades";
const REDIRECT_REASON: &str = "non-authoritative-reason";

impl Request {
    /// Proposes a browser-generated hop before dispatching a same-host HTTP navigation.
    pub fn same_host_https_upgrade(&self) -> Option<RedirectInfo> {
        let url = &self.url;
        let source = self
            .redirect_chain()
            .last()
            .map(|redirect| &redirect.from_url)
            .or_else(|| self.initiator_url())?;
        if source.scheme() != "https"
            || source.port().is_some()
            || source.host() != url.host()
            || url.port().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return None;
        }
        self.https_upgrade_redirect(url)
    }

    /// Handles the empty-HTTP-response compatibility retry for a caller-owned hop.
    pub fn https_upgrade_after_empty_response(
        &self,
        error: &anyhow::Error,
    ) -> Option<RedirectInfo> {
        if !has_curl_error(error, curl::Error::is_got_nothing) {
            return None;
        }
        self.https_upgrade_redirect(&self.url)
    }

    /// The caller records `original` only for an opportunistic upgrade. Run
    /// this check after a transport failure before any response head was delivered.
    pub fn https_upgrade_fallback(
        &self,
        original: &Url,
        error: &anyhow::Error,
    ) -> Option<RedirectInfo> {
        let upgrade = self.redirect_chain().last()?;
        if !self.is_safe_top_level_navigation()
            || self.upload_len().is_some()
            || !is_https_upgrade(upgrade)
            || &upgrade.from_url != original
            || upgrade.to_url != self.url
            || !has_curl_error(error, |error| {
                // Certificate verification, cancellation, timeouts and policy
                // failures never cause a cleartext retry.
                error.is_got_nothing()
                    || error.is_couldnt_connect()
                    || error.is_send_error()
                    || error.is_recv_error()
                    || error.is_ssl_connect_error()
                    // A clean TLS close can be reported as a truncated HTTP
                    // head. Other malformed server or proxy replies share
                    // this curl code and do not qualify for fallback.
                    || (error.code() == curl_sys::CURLE_FTP_WEIRD_SERVER_REPLY
                        && error.extra_description() == Some("Truncated response headers"))
            })
        {
            return None;
        }
        Some(redirect(
            self.url.clone(),
            original.clone(),
            InternalRedirectKind::HttpsFallback,
        ))
    }

    fn https_upgrade_redirect(&self, url: &Url) -> Option<RedirectInfo> {
        if !self.is_safe_top_level_navigation()
            || self.redirect_chain().iter().any(|hop| {
                is_https_upgrade(hop)
                    && hop.from_url[..Position::AfterQuery] == url[..Position::AfterQuery]
            })
        {
            return None;
        }
        let upgraded = http_navigation_https_url(url)?;
        Some(redirect(
            url.clone(),
            upgraded,
            InternalRedirectKind::HttpsUpgrade,
        ))
    }

    fn is_safe_top_level_navigation(&self) -> bool {
        self.is_top_level_navigation_request()
            && (self.method.eq_ignore_ascii_case("GET") || self.method.eq_ignore_ascii_case("HEAD"))
    }
}

fn is_https_upgrade(redirect: &RedirectInfo) -> bool {
    redirect.source == RedirectSource::Internal(InternalRedirectKind::HttpsUpgrade)
}

fn has_curl_error(error: &anyhow::Error, matches: impl Fn(&curl::Error) -> bool) -> bool {
    error
        .chain()
        .filter_map(|cause| cause.downcast_ref::<curl::Error>())
        .any(matches)
}

fn http_navigation_https_url(url: &Url) -> Option<Url> {
    if url.scheme() != "http" {
        return None;
    }
    let Host::Domain(domain) = url.host()? else {
        return None;
    };
    let domain = domain.trim_end_matches('.').to_ascii_lowercase();
    // Special-use domains may have private servers and transport rules.
    if !domain.contains('.')
        || [
            "localhost",
            "test",
            "invalid",
            "example",
            "local",
            "internal",
        ]
        .into_iter()
        .any(|suffix| domain == suffix || domain.ends_with(&format!(".{suffix}")))
    {
        return None;
    }
    let mut upgraded = url.clone();
    upgraded.set_scheme("https").ok()?;
    Some(upgraded)
}

fn redirect(from_url: Url, to_url: Url, kind: InternalRedirectKind) -> RedirectInfo {
    let mut headers = vec![("location".to_owned(), to_url.to_string().into_bytes())];
    match kind {
        InternalRedirectKind::HttpsUpgrade | InternalRedirectKind::HttpsFallback => {
            headers.push((REDIRECT_REASON.to_owned(), UPGRADE.to_vec()));
        }
        InternalRedirectKind::CriticalClientHintRestart => {}
    }
    RedirectInfo {
        source: RedirectSource::Internal(kind),
        from_url,
        headers,
        to_url,
        status: 307,
        network_extra_info_available: false,
        request_extra_info: None,
        dispatched_request: None,
        response_extra_info: None,
        redirect_has_extra_info: false,
        request_cookie_report: None,
        cookie_set_reports: Vec::new(),
        from_cache: false,
        negotiated_http_version: Some(NegotiatedHttpVersion::Http11),
    }
}
