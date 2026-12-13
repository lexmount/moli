use std::{
    collections::HashSet,
    net::{IpAddr, ToSocketAddrs},
    sync::Arc,
    time::Duration,
};

use crate::DnsTarget;

/// All candidates for one endpoint, with optional TLS handshake metadata.
/// Transport admission must consider the complete address set on every use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DnsAnswer {
    pub addresses: Arc<[IpAddr]>,
    pub ech_config: Option<Arc<[u8]>>,
    pub ttl: Duration,
}

impl DnsAnswer {
    pub fn from_addresses(addresses: Arc<[IpAddr]>) -> Self {
        Self {
            addresses,
            ech_config: None,
            ttl: Duration::MAX,
        }
    }
}

pub type DnsAnswerResult = Result<DnsAnswer, Arc<str>>;

/// System lookups expose just the address list.
pub type DnsLookupResult = Result<Arc<[IpAddr]>, Arc<str>>;

pub(crate) type DnsLookup = dyn Fn(&DnsTarget) -> DnsLookupResult + Send + Sync + 'static;

pub(crate) fn system_dns_lookup(target: &DnsTarget) -> DnsLookupResult {
    let socket_addresses = (target.host(), target.port())
        .to_socket_addrs()
        .map_err(|error| {
            Arc::from(format!(
                "failed to resolve {}:{}: {error}",
                target.host(),
                target.port()
            ))
        })?;
    let mut seen = HashSet::new();
    let addresses = socket_addresses
        .map(|address| address.ip())
        .filter(|address| seen.insert(*address))
        .collect::<Vec<_>>();
    if addresses.is_empty() {
        return Err(Arc::from(format!(
            "DNS resolution returned no addresses for {}:{}",
            target.host(),
            target.port()
        )));
    }
    Ok(Arc::from(addresses))
}
