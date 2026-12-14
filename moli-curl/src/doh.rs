use std::{
    fmt,
    net::IpAddr,
    path::PathBuf,
    str::FromStr,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use curl::easy::{Easy2, Handler, List, WriteError};
use moli_dns_resolver::{
    DnsAnswerResult, DnsCachePartition, DnsLookupResult, DnsResolverService, DnsTarget, DohQuery,
    DohResponse,
};
use url::{Host, Url};

use crate::{
    CurlTlsConfig, HostResolveOverrides, NetworkAddressPolicy, dns_adapter::curl_resolve_entry,
};

/// Policy for the origin's TLS ClientHello, independent of the resolver's TLS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EchMode {
    Disabled,
    Opportunistic,
    Required,
}

impl FromStr for EchMode {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "false" => Ok(Self::Disabled),
            "true" => Ok(Self::Opportunistic),
            "hard" => Ok(Self::Required),
            _ => Err("expected false, true or hard"),
        }
    }
}

/// An HTTPS resolver for direct requests. Avoid logging paths or query tokens.
#[derive(Clone, PartialEq, Eq)]
pub struct DnsOverHttps {
    url: Arc<Url>,
    ech: EchMode,
}

impl fmt::Debug for DnsOverHttps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DnsOverHttps")
            .field("origin", &self.url.origin().ascii_serialization())
            .field("ech", &self.ech)
            .finish()
    }
}

impl DnsOverHttps {
    pub fn new(url: Url, mode: Option<EchMode>) -> Result<Self> {
        ensure!(
            url.scheme() == "https"
                && url.has_host()
                && url.port() != Some(0)
                && url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none(),
            "--doh-url requires an HTTPS URL without credentials or a fragment"
        );
        // The bundled Unix TLS backend uses AWS-LC. Windows uses Schannel.
        let ech = match mode {
            Some(EchMode::Disabled) => EchMode::Disabled,
            _ if cfg!(unix) => mode.unwrap_or(EchMode::Opportunistic),
            None => EchMode::Disabled,
            Some(_) => bail!("--ech requires an ECH-capable TLS backend"),
        };
        Ok(Self {
            url: Arc::new(url),
            ech,
        })
    }

    pub fn url(&self) -> &Url {
        &self.url
    }

    pub fn ech(&self) -> EchMode {
        self.ech
    }

    pub(crate) fn ech_for_url(&self, url: &Url) -> EchMode {
        match url.scheme() {
            "https" | "wss" => self.ech,
            _ => EchMode::Disabled,
        }
    }
}

/// Connection inputs for a single direct endpoint. No origin credentials
/// or certificate exceptions are carried to the DNS server.
#[derive(Clone, Debug)]
pub(crate) struct DohLookup {
    resolver: DnsOverHttps,
    bootstrap: Option<Arc<[IpAddr]>>,
    ca_cert: Option<PathBuf>,
    pinned: Option<Arc<[IpAddr]>>,
    ech: EchMode,
}

impl DohLookup {
    pub(crate) fn new(
        resolver: &DnsOverHttps,
        overrides: &HostResolveOverrides,
        tls: &CurlTlsConfig,
        pinned: Option<&[IpAddr]>,
        ech: EchMode,
    ) -> Self {
        let url = resolver.url();
        let bootstrap = match url.host().expect("validated DoH URL") {
            Host::Ipv4(ip) => Some(Arc::from([IpAddr::V4(ip)])),
            Host::Ipv6(ip) => Some(Arc::from([IpAddr::V6(ip)])),
            Host::Domain(host) => overrides
                .addresses_for(host, url.port_or_known_default().unwrap())
                .map(Arc::from),
        };
        Self {
            resolver: resolver.clone(),
            bootstrap,
            ca_cert: tls.ca_cert.clone(),
            pinned: pinned.map(Arc::from),
            ech,
        }
    }

    pub(crate) fn resolve(
        &self,
        service: &'static DnsResolverService,
        partition: DnsCachePartition,
        target: DnsTarget,
        policy: NetworkAddressPolicy,
        complete: impl FnOnce(DnsAnswerResult) + Send + 'static,
    ) {
        let url = self.resolver.url.clone();
        let endpoint = DnsTarget::new(
            url.host_str().unwrap(),
            url.port_or_known_default().unwrap(),
        );
        let pinned = self.pinned.clone();
        let ca_cert = self.ca_cert.clone();
        let https_record = self.ech != EchMode::Disabled;
        // Submit the DoH work only after bootstrap finishes. Even a one-worker
        // pool must never block waiting on another lookup from the same pool.
        let submit = move |result: DnsLookupResult| {
            let bootstrap = match result {
                Ok(addresses) => addresses,
                Err(err) => return complete(Err(err)),
            };
            if let Err(err) =
                policy.check_addresses(&bootstrap, &url.origin().ascii_serialization())
            {
                return complete(Err(Arc::from(err.to_string())));
            }
            let query = DohQuery {
                resolver: Arc::from(url.as_str()),
                bootstrap: bootstrap.clone(),
                ca_cert: ca_cert.clone(),
                pinned,
                https_record,
            };
            let mut session = None;
            service.resolve_doh(
                partition,
                target,
                query,
                move |wire| {
                    if session.is_none() {
                        session = Some(DohSession::new(&url, &bootstrap, ca_cert.clone())?);
                    }
                    session.as_mut().unwrap().post(wire)
                },
                complete,
            );
        };
        match &self.bootstrap {
            Some(addresses) => submit(Ok(addresses.clone())),
            None => service.resolve(partition, endpoint, submit),
        }
    }

    pub(crate) fn install_ech<H: Handler>(
        &self,
        easy: &mut Easy2<H>,
        config: Option<&[u8]>,
    ) -> Result<()> {
        let mode = match self.ech {
            EchMode::Disabled => return Ok(()),
            EchMode::Opportunistic => "true",
            EchMode::Required => "hard",
        };
        let Some(config) = config else {
            if self.ech == EchMode::Required {
                // Preserve the transport error exposed by hard ECH even
                // though we can now reject before starting the connection.
                let mut error = curl::Error::new(curl_sys::CURLE_SSL_CONNECT_ERROR);
                error.set_extra("ECH: no ECH configuration in the HTTPS record".to_owned());
                return Err(error.into());
            }
            return Ok(());
        };
        // Set the mode before the list. An ecl: value by itself selects hard.
        easy.ech(mode)?;
        easy.ech(&format!("ecl:{}", STANDARD.encode(config)))
            .context("failed to install the resolved ECH configuration")
    }
}

/// A worker owns one easy handle for the entire lookup. It can reuse the
/// connection across questions without taking a slot on the caller's Multi.
struct DohSession {
    easy: Easy2<Body>,
    deadline: Instant,
}

impl DohSession {
    fn new(url: &Url, bootstrap: &[IpAddr], ca_cert: Option<PathBuf>) -> Result<Self> {
        ensure!(!bootstrap.is_empty(), "DoH resolver has no addresses");
        let mut easy = Easy2::new(Body::default());
        easy.url(url.as_str())?;
        easy.signal(false)?;
        easy.proxy("")?;
        easy.follow_location(false)?;
        if let Some(Host::Domain(host)) = url.host() {
            let mut list = List::new();
            list.append(&curl_resolve_entry(
                host,
                url.port_or_known_default().unwrap(),
                bootstrap,
            ))?;
            easy.resolve(list)?;
        }
        CurlTlsConfig {
            ca_cert,
            ..Default::default()
        }
        .configure(&mut easy, false)?;
        let mut headers = List::new();
        headers.append("Accept: application/dns-message")?;
        headers.append("Content-Type: application/dns-message")?;
        easy.http_headers(headers)?;
        Ok(Self {
            easy,
            deadline: Instant::now() + Duration::from_secs(10),
        })
    }

    fn post(&mut self, wire: &[u8]) -> Result<DohResponse> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        ensure!(
            remaining >= Duration::from_millis(1),
            "DoH lookup timed out"
        );
        self.easy.timeout(remaining)?;
        self.easy.post_fields_copy(wire)?;
        self.easy.perform().context("DoH HTTPS request failed")?;
        let status = self.easy.response_code()?;
        ensure!((200..300).contains(&status), "DoH HTTP status {status}");
        ensure!(
            self.easy.content_type()?.is_some_and(|ty| ty
                .split(';')
                .next()
                .unwrap()
                .trim()
                .eq_ignore_ascii_case("application/dns-message")),
            "invalid DoH response type"
        );
        Ok(std::mem::take(&mut self.easy.get_mut().0))
    }
}

#[derive(Default)]
struct Body(DohResponse);

impl Handler for Body {
    fn write(&mut self, data: &[u8]) -> std::result::Result<usize, WriteError> {
        if self.0.wire.len() + data.len() > u16::MAX as usize {
            return Ok(0);
        }
        self.0.wire.extend_from_slice(data);
        Ok(data.len())
    }

    fn header(&mut self, data: &[u8]) -> bool {
        if let Ok(line) = std::str::from_utf8(data)
            && let Some((name, value)) = line.split_once(':')
        {
            if name.eq_ignore_ascii_case("Age") {
                self.0.age = self.0.age.max(value.trim().parse().unwrap_or(u32::MAX));
            } else if name.eq_ignore_ascii_case("Cache-Control") {
                for directive in value.split(',').map(str::trim) {
                    let (key, val) = directive.split_once('=').unwrap_or((directive, ""));
                    let max_age = match key.trim().to_ascii_lowercase().as_str() {
                        "no-cache" | "no-store" => 0,
                        "max-age" => val.trim().trim_matches('"').parse().unwrap_or(0),
                        _ => continue,
                    };
                    self.0.max_age = Some(self.0.max_age.unwrap_or(u32::MAX).min(max_age));
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_size_limit_applies_across_chunks() {
        let mut body = Body::default();
        let limit = usize::from(u16::MAX);
        assert_eq!(body.write(&vec![0; limit - 1]).unwrap(), limit - 1);
        assert_eq!(body.write(&[1]).unwrap(), 1);
        assert_eq!(body.write(&[2]).unwrap(), 0);
        assert_eq!(body.0.wire.len(), limit);
        assert_eq!(body.0.wire.last(), Some(&1));
    }
}
