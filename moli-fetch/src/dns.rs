use anyhow::Result;
use moli_curl::ConnectionResolution;
use moli_url_policy::ensure_http_network_transport_url;
use url::Url;

use crate::{
    FetchConfig,
    proxy::{HttpProxyRoute, resolve_http_proxy_route},
};

pub(crate) struct HttpConnection {
    pub(crate) route: HttpProxyRoute,
    pub(crate) endpoint: ConnectionResolution,
}

pub(crate) fn resolve_http_connection(config: &FetchConfig, url: &Url) -> Result<HttpConnection> {
    ensure_http_network_transport_url(url)?;
    if crate::should_request_be_blocked_due_to_bad_port(url) {
        return Err(crate::error::UnsafePort(url.clone()).into());
    }
    let route = resolve_http_proxy_route(config, url)?;
    let endpoint = connection_resolution(config, url, &route)?;
    Ok(HttpConnection { route, endpoint })
}

fn connection_resolution(
    config: &FetchConfig,
    url: &Url,
    proxy_route: &HttpProxyRoute,
) -> Result<ConnectionResolution> {
    proxy_route.resolve_connection_with_doh(
        url,
        config.host_resolve_config().overrides(),
        config.network_address_policy(),
        config.dns_over_https().map(|d| (d, config.tls_config())),
    )
}

#[cfg(test)]
mod tests {
    use moli_dns_resolver::DnsTarget;

    use super::*;

    #[derive(Debug, PartialEq, Eq)]
    enum FetchCurlDnsAdmission {
        NoSharedResolution,
        DirectTarget(DnsTarget),
        ProxyEndpoint(DnsTarget),
    }

    fn admission(
        config: &FetchConfig,
        raw_url: &str,
        proxy_route: &HttpProxyRoute,
    ) -> FetchCurlDnsAdmission {
        admission_result(config, raw_url, proxy_route).expect("test DNS admission should succeed")
    }

    fn admission_result(
        config: &FetchConfig,
        raw_url: &str,
        proxy_route: &HttpProxyRoute,
    ) -> Result<FetchCurlDnsAdmission> {
        let url = Url::parse(raw_url).expect("test URL should parse");
        let resolution = connection_resolution(config, &url, proxy_route)?;
        Ok(match resolution.dns_resolution.target().cloned() {
            None => FetchCurlDnsAdmission::NoSharedResolution,
            Some(target) if proxy_route.is_proxy() => FetchCurlDnsAdmission::ProxyEndpoint(target),
            Some(target) => FetchCurlDnsAdmission::DirectTarget(target),
        })
    }

    fn direct_target(host: &str, port: u16) -> FetchCurlDnsAdmission {
        FetchCurlDnsAdmission::DirectTarget(DnsTarget::new(host, port))
    }

    fn proxy_endpoint(host: &str, port: u16) -> FetchCurlDnsAdmission {
        FetchCurlDnsAdmission::ProxyEndpoint(DnsTarget::new(host, port))
    }

    fn proxy_route(raw: &str) -> HttpProxyRoute {
        HttpProxyRoute::from_proxy_url(raw).expect("test proxy URL should parse")
    }

    #[test]
    fn invalid_overrides_leave_the_shared_configuration_intact() -> Result<()> {
        let mut config = FetchConfig::default();
        config.set_http_host_resolve(vec![
            " localhost:80: 1.1.1.1 , [2001:db8::1] ".to_owned(),
            " [2001:db8::2]:443: 192.0.2.1 ".to_owned(),
        ])?;
        let original = config.clone();
        let overrides = original.host_resolve_config().overrides();
        assert_eq!(
            overrides.normalized_entries(),
            [
                "localhost:80:1.1.1.1,[2001:db8::1]",
                "[2001:db8::2]:443:192.0.2.1"
            ]
        );
        for invalid in [
            "+example.test:443:93.184.216.34",
            "-example.test:443",
            "-example.test:443:93.184.216.34",
            "example.test:443:not-an-address",
        ] {
            config
                .set_http_host_resolve(vec![
                    "localhost:80:192.0.2.2".to_owned(),
                    invalid.to_owned(),
                ])
                .expect_err("reject the entire replacement at configuration time");
            assert_eq!(config, original);
            assert!(std::ptr::eq(
                config.host_resolve_config().overrides(),
                overrides
            ));
        }

        config.set_http_host_resolve(Vec::new())?;
        assert!(config.http_host_resolve().is_empty());
        assert_eq!(
            config
                .host_resolve_config()
                .overrides()
                .addresses_for("localhost", 80),
            None
        );
        assert!(overrides.addresses_for("localhost", 80).is_some());
        Ok(())
    }

    #[test]
    fn direct_http_and_https_domains_use_shared_resolution() {
        let config = FetchConfig::default();

        assert_eq!(
            admission(&config, "http://example.test/path", &HttpProxyRoute::Direct),
            direct_target("example.test", 80)
        );
        assert_eq!(
            admission(
                &config,
                "https://example.test:8443/path",
                &HttpProxyRoute::Direct,
            ),
            direct_target("example.test", 8443)
        );
    }

    #[test]
    fn doh_preserves_proxy_dns_static_addresses_and_address_admission() -> Result<()> {
        let mut config = FetchConfig::default();
        config.set_dns_over_https(Some(crate::DnsOverHttps::new(
            Url::parse("https://resolver.test/dns-query")?,
            None,
        )?));
        let direct = HttpProxyRoute::Direct;
        let url = "https://origin.test/path";
        assert_eq!(
            admission(&config, url, &direct),
            direct_target("origin.test", 443)
        );
        let proxy = proxy_route("http://proxy.test:8080");
        assert_eq!(
            admission(&config, url, &proxy),
            proxy_endpoint("proxy.test", 8080)
        );
        config.set_http_host_resolve(vec!["proxy.test:8080:127.0.0.1".into()])?;
        assert_eq!(
            admission(&config, url, &proxy),
            FetchCurlDnsAdmission::NoSharedResolution
        );
        config.set_network_blocking(true, Vec::new());
        assert_eq!(
            admission(&config, url, &direct),
            direct_target("origin.test", 443)
        );
        assert!(admission_result(&config, "https://127.0.0.1/", &direct).is_err());
        config.set_http_host_resolve(vec!["origin.test:443:127.0.0.1".into()])?;
        assert!(
            admission_result(&config, url, &direct)
                .unwrap_err()
                .to_string()
                .contains("blocked private")
        );
        config.set_network_blocking(false, Vec::new());
        let pinned = connection_resolution(&config, &Url::parse(url)?, &direct)?;
        assert_eq!(
            pinned.resolve_entry.as_deref(),
            Some("origin.test:443:127.0.0.1")
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn hard_ech_must_not_silently_use_a_proxy_or_ip_literal() -> Result<()> {
        let mut config = FetchConfig::default();
        config.set_dns_over_https(Some(crate::DnsOverHttps::new(
            Url::parse("https://resolver.test/dns-query")?,
            Some(crate::EchMode::Required),
        )?));
        for (url, route) in [
            (
                "https://origin.test/",
                proxy_route("http://proxy.test:8080"),
            ),
            ("https://127.0.0.1/", HttpProxyRoute::Direct),
        ] {
            assert!(
                admission_result(&config, url, &route)
                    .unwrap_err()
                    .to_string()
                    .contains("--ech hard")
            );
        }
        Ok(())
    }

    #[test]
    fn ip_literals_and_matching_host_resolve_entries_need_no_shared_resolution() {
        let mut config = FetchConfig::default();

        assert_eq!(
            admission(&config, "http://127.0.0.1/path", &HttpProxyRoute::Direct,),
            FetchCurlDnsAdmission::NoSharedResolution
        );
        assert_eq!(
            admission(&config, "http://[::1]/path", &HttpProxyRoute::Direct,),
            FetchCurlDnsAdmission::NoSharedResolution
        );
        config
            .set_http_host_resolve(vec!["example.test:80:127.0.0.1".to_owned()])
            .unwrap();
        assert_eq!(
            admission(&config, "http://example.test/path", &HttpProxyRoute::Direct,),
            FetchCurlDnsAdmission::NoSharedResolution
        );
        assert_eq!(
            admission(&config, "http://other.test/path", &HttpProxyRoute::Direct,),
            direct_target("other.test", 80),
            "an unrelated host-resolve entry must not return DNS ownership to curl"
        );
    }

    #[test]
    fn selected_proxy_domain_uses_shared_endpoint_resolution() {
        let config = FetchConfig::default();

        for (proxy, port) in [
            ("http://proxy.test:8080", 8080),
            ("https://proxy.test:8443", 8443),
        ] {
            assert_eq!(
                admission(
                    &config,
                    "https://api.example.test/path",
                    &proxy_route(proxy),
                ),
                proxy_endpoint("proxy.test", port)
            );
        }
    }

    #[test]
    fn selected_proxy_ip_needs_no_shared_resolution_even_with_address_policy() {
        let mut config = FetchConfig::default();
        config.set_network_blocking(true, Vec::new());

        assert_eq!(
            admission(
                &config,
                "https://api.example.test/path",
                &proxy_route("http://192.0.2.1:8080"),
            ),
            FetchCurlDnsAdmission::NoSharedResolution
        );
    }

    #[test]
    fn proxy_endpoint_override_needs_no_dns_but_target_override_is_rejected() {
        let route = proxy_route("http://proxy.test:8080");
        let mut config = FetchConfig::default();
        config
            .set_http_host_resolve(vec!["proxy.test:8080:192.0.2.1".to_owned()])
            .unwrap();
        assert_eq!(
            admission(&config, "https://api.example.test/path", &route),
            FetchCurlDnsAdmission::NoSharedResolution
        );

        config
            .set_http_host_resolve(vec!["api.example.test:443:198.51.100.1".to_owned()])
            .unwrap();
        let error = admission_result(&config, "https://api.example.test/path", &route)
            .expect_err("a target override cannot affect remote proxy DNS");
        assert!(error.to_string().contains("would be ignored"), "{error:#}");
    }

    #[test]
    fn address_policy_does_not_reject_proxy_resolved_target() {
        let mut config = FetchConfig::default();
        config.set_network_blocking(true, Vec::new());

        assert_eq!(
            admission(
                &config,
                "https://api.example.test/path",
                &proxy_route("http://proxy.test:8080"),
            ),
            proxy_endpoint("proxy.test", 8080)
        );
    }
}
