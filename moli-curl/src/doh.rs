use std::{fmt, str::FromStr, sync::Arc};

use anyhow::{Context, Result, bail, ensure};
use curl::easy::{Easy2, Handler};
use url::Url;

use crate::{CurlTlsConfig, HostResolveOverrides, dns_adapter::curl_resolve_entry};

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

    pub(crate) fn bootstrap(&self, overrides: &HostResolveOverrides) -> Option<String> {
        let host = self.url.host_str()?;
        let port = self.url.port_or_known_default()?;
        let addresses = overrides.addresses_for(host, port)?;
        Some(curl_resolve_entry(host, port, addresses))
    }

    pub(crate) fn configure<H: Handler>(
        &self,
        easy: &mut Easy2<H>,
        url: &Url,
        tls: &CurlTlsConfig,
    ) -> Result<()> {
        // libcurl copies CAINFO to its internal DoH handles. Keep resolver
        // verification enabled for HTTP origins and insecure origin TLS too.
        if let Some(ca) = &tls.ca_cert {
            easy.cainfo(ca)
                .context("failed to configure the DoH CA bundle")?;
        }
        easy.doh_url(Some(self.url.as_str()))
            .context("failed to enable DNS over HTTPS")?;
        let mode = match self.ech_for_url(url) {
            EchMode::Disabled => return Ok(()),
            EchMode::Opportunistic => "true",
            EchMode::Required => "hard",
        };
        easy.ech(mode)
            .context("failed to configure Encrypted Client Hello")
    }
}
