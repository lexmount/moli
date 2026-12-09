use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use curl::easy::{Easy2, Handler};
use moli_curl::{CurlMultiJob, CurlMultiRuntime, CurlTlsCertificateExceptions};
use url::Url;

use crate::{FetchConfig, Request, RequestCredentialsMode, blocking, dns, proxy};

struct CertificateProbe;

impl Handler for CertificateProbe {}

pub(crate) fn approve(
    config: &FetchConfig,
    store: &CurlTlsCertificateExceptions,
    url: &Url,
) -> Result<()> {
    ensure!(
        url.scheme() == "https",
        "certificate exception requires HTTPS"
    );
    let origin = Url::parse(&url.origin().ascii_serialization())?;
    let route = proxy::resolve_http_proxy_route(config, &origin)?;
    let dns_resolution = dns::curl_dns_resolution(config, &origin, &route)?;
    let request =
        Request::get(origin.as_str())?.with_credentials_mode(RequestCredentialsMode::Omit);
    let mut easy = Easy2::new(CertificateProbe);
    blocking::configure_easy(
        &mut easy,
        config,
        &route,
        &request,
        &origin,
        None,
        blocking::RequestHttpVersion::Http1Only,
        None,
    )?;
    // This isolated handshake observes the server key. No HTTP request data or
    // client identity goes to the origin, and proxy verification still applies.
    easy.connect_only(true)?;
    easy.certinfo(true)?;
    easy.ssl_verify_peer(false)?;
    easy.ssl_verify_host(false)?;
    let (runtime, completions) = CurlMultiRuntime::new(Default::default())?;
    runtime
        .http_sender()
        .submit(CurlMultiJob {
            easy,
            context: (),
            origin: None,
            deadline: Some(Instant::now() + Duration::from_secs(5)),
            dns_resolution,
            priority: 0,
            label: origin.to_string(),
        })
        .map_err(|error| error.error)?;
    let completion = completions.recv().context("TLS probe did not complete")?;
    completion
        .result
        .context("inspect the server certificate")?;
    let easy = completion
        .easy
        .context("TLS probe returned no connection")?;
    store.approve(&origin, &easy)
}
