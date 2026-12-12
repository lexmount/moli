use std::{
    hash::{BuildHasher, RandomState},
    net::{IpAddr, Ipv6Addr},
    sync::Arc,
};

use anyhow::{Context, Result, bail};
use hashbrown::HashTable;
use smallvec::SmallVec;

use crate::dns_adapter::curl_resolve_entry;

/// Parsed once at configuration time and shared by HTTP and WebSocket requests.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostResolveConfig(Arc<HostResolveConfigInner>);

#[derive(Debug, Default, PartialEq, Eq)]
struct HostResolveConfigInner {
    entries: Vec<String>,
    overrides: HostResolveOverrides,
}

impl TryFrom<Vec<String>> for HostResolveConfig {
    type Error = anyhow::Error;

    fn try_from(entries: Vec<String>) -> Result<Self> {
        let overrides = HostResolveOverrides::parse(&entries)?;
        Ok(Self(Arc::new(HostResolveConfigInner {
            entries,
            overrides,
        })))
    }
}

impl HostResolveConfig {
    pub fn entries(&self) -> &[String] {
        &self.0.entries
    }

    pub fn overrides(&self) -> &HostResolveOverrides {
        &self.0.overrides
    }
}

// In the host_resolve benchmark, a scan is competitive for 64 rules on
// eight ports, but already much slower for 64 rules sharing a single port.
const INDEX_THRESHOLD: usize = 64;

#[derive(Debug, Clone, Default)]
pub struct HostResolveOverrides {
    // Keep every rule in input order for normalized_entries.
    entries: Vec<HostResolveEntry>,
    index: Option<HostIndex>,
}

impl PartialEq for HostResolveOverrides {
    fn eq(&self, other: &Self) -> bool {
        self.entries == other.entries
    }
}

impl Eq for HostResolveOverrides {}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HostResolveEntry {
    // Keep the configured spelling for normalized_entries, but match IPv6 by value.
    host: Box<str>,
    ipv6: Option<Ipv6Addr>,
    port: u16,
    addresses: SmallVec<[IpAddr; 1]>,
}

impl HostResolveEntry {
    fn matches(&self, host: &str, ipv6: Option<Ipv6Addr>, port: u16) -> bool {
        self.port == port
            && match ipv6 {
                Some(ip) => self.ipv6 == Some(ip),
                None => self.host.eq_ignore_ascii_case(host),
            }
    }
}

fn ipv6_literal(host: &str) -> Option<Ipv6Addr> {
    if host.contains(':') {
        host.parse().ok()
    } else {
        None
    }
}

// The ordered entries own the keys. Store only positions here and compare
// the corresponding entry on every hash match, including during insertion.
#[derive(Debug, Clone)]
struct HostIndex {
    hashes: RandomState,
    positions: HashTable<usize>,
}

impl HostIndex {
    fn new(entries: &[HostResolveEntry]) -> Self {
        let hashes = RandomState::new();
        let mut positions = HashTable::with_capacity(entries.len());
        let hash_at = |&i: &usize| {
            let entry = &entries[i];
            endpoint_hash(&hashes, &entry.host, entry.ipv6, entry.port)
        };
        for (i, entry) in entries.iter().enumerate() {
            // Replace the position of an earlier rule for the same endpoint.
            positions
                .entry(
                    hash_at(&i),
                    |&j| entries[j].matches(&entry.host, entry.ipv6, entry.port),
                    hash_at,
                )
                .insert(i);
        }
        Self { hashes, positions }
    }
}

fn endpoint_hash(hashes: &RandomState, host: &str, ipv6: Option<Ipv6Addr>, port: u16) -> u64 {
    if let Some(ip) = ipv6 {
        hashes.hash_one((port, ip))
    } else if host.bytes().any(|b| b.is_ascii_uppercase()) {
        hashes.hash_one((port, host.to_ascii_lowercase()))
    } else {
        hashes.hash_one((port, host))
    }
}

impl HostResolveOverrides {
    /// Parse only permanent address overrides owned by Moli.
    ///
    /// libcurl also accepts `+` temporary cache entries and `-` removals. Moli
    /// deliberately excludes both: expiry or removal could return a direct
    /// request hostname to libcurl's resolver after the routing and address
    /// admission decision was made.
    pub fn parse(entries: &[String]) -> Result<Self> {
        let mut overrides = Self::parse_for_request(entries)?;
        if entries.len() >= INDEX_THRESHOLD {
            overrides.index = Some(HostIndex::new(&overrides.entries));
        }
        Ok(overrides)
    }

    // Explicit WebSocket overrides are used for at most two lookups.
    pub(crate) fn parse_for_request(rules: &[String]) -> Result<Self> {
        let mut entries = Vec::with_capacity(rules.len());
        for rule in rules {
            entries.push(parse_entry(rule)?);
        }
        Ok(Self {
            entries,
            index: None,
        })
    }

    pub fn normalized_entries(&self) -> Vec<String> {
        self.entries
            .iter()
            .map(|entry| curl_resolve_entry(&entry.host, entry.port, &entry.addresses))
            .collect()
    }

    pub fn addresses_for(&self, host: &str, port: u16) -> Option<&[IpAddr]> {
        if self.entries.is_empty() {
            return None;
        }
        let host = host.trim_matches(['[', ']']);
        let ipv6 = ipv6_literal(host);
        if let Some(index) = &self.index {
            let find = |host: &str, ipv6| {
                let hash = endpoint_hash(&index.hashes, host, ipv6, port);
                index
                    .positions
                    .find(hash, |&i| self.entries[i].matches(host, ipv6, port))
            };
            let &i = find(host, ipv6).or_else(|| find("*", None))?;
            return Some(&self.entries[i].addresses);
        }
        let mut wildcard_match = None;
        for entry in self.entries.iter().rev() {
            if entry.matches(host, ipv6, port) {
                return Some(&entry.addresses);
            }
            if entry.port == port && entry.host.as_ref() == "*" && wildcard_match.is_none() {
                wildcard_match = Some(entry.addresses.as_slice());
            }
        }
        wildcard_match
    }
}

fn parse_entry(entry: &str) -> Result<HostResolveEntry> {
    let entry = entry.trim();
    if entry.starts_with('+') || entry.starts_with('-') {
        bail!("--http-host-resolve does not support `+` or `-` prefixes; use HOST:PORT:ADDR");
    }

    let (host, port, address) = split_entry(entry)?;
    let port = port
        .parse::<u16>()
        .with_context(|| format!("invalid --http-host-resolve port in `{entry}`"))?;
    let mut addresses = SmallVec::new();
    for address in address.split(',').map(str::trim) {
        if address.is_empty() {
            bail!("--http-host-resolve entries must not contain empty addresses");
        }
        let address = address.trim_matches(['[', ']']);
        let address = address
            .parse::<IpAddr>()
            .with_context(|| format!("invalid --http-host-resolve address in `{entry}`"))?;
        if !addresses.contains(&address) {
            addresses.push(address);
        }
    }

    let host = host.trim_matches(['[', ']']);
    Ok(HostResolveEntry {
        host: host.into(),
        ipv6: ipv6_literal(host),
        port,
        addresses,
    })
}

fn split_entry(entry: &str) -> Result<(&str, &str, &str)> {
    if let Some(entry) = entry.strip_prefix('[') {
        let Some(host_end) = entry.find(']') else {
            bail!("--http-host-resolve must be in HOST:PORT:ADDR form");
        };
        let host = &entry[..host_end];
        let remainder = &entry[host_end + 1..];
        let Some(remainder) = remainder.strip_prefix(':') else {
            bail!("--http-host-resolve must be in HOST:PORT:ADDR form");
        };
        let Some((port, address)) = remainder.split_once(':') else {
            bail!("--http-host-resolve must be in HOST:PORT:ADDR form");
        };
        if host.trim().is_empty() || port.trim().is_empty() || address.trim().is_empty() {
            bail!("--http-host-resolve must be in HOST:PORT:ADDR form");
        }
        return Ok((host.trim(), port.trim(), address.trim()));
    }

    let mut parts = entry.splitn(3, ':');
    let host = parts.next().unwrap_or_default().trim();
    let port = parts.next().unwrap_or_default().trim();
    let address = parts.next().unwrap_or_default().trim();
    if host.is_empty() || port.is_empty() || address.is_empty() {
        bail!("--http-host-resolve must be in HOST:PORT:ADDR form");
    }
    Ok((host, port, address))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_and_single_request_lists_select_the_same_addresses() {
        let mut rules = Vec::from(
            [
                "*:80:192.0.2.1",
                "EXAMPLE.test:80:192.0.2.2",
                "example.TEST:80:192.0.2.3,[2001:db8::1]",
                "example.test:443:192.0.2.4",
                "[::ffff:192.0.2.1]:80:192.0.2.5",
                "[::ffff:c000:201]:80:192.0.2.6",
                "[::c000:201]:80:192.0.2.7",
                "*:80:192.0.2.8",
            ]
            .map(str::to_owned),
        );
        rules.extend((rules.len()..INDEX_THRESHOLD).map(|i| format!("extra{i}.test:80:127.0.0.1")));
        let small = HostResolveOverrides::parse(&rules[..INDEX_THRESHOLD - 1]).unwrap();
        let once = HostResolveOverrides::parse_for_request(&rules).unwrap();
        let indexed = HostResolveOverrides::parse(&rules).unwrap();
        assert!(small.index.is_none());
        assert!(once.index.is_none());
        assert!(indexed.index.is_some());
        assert_eq!(indexed, once);
        let normalized = indexed.normalized_entries();
        assert_eq!(normalized.len(), rules.len());
        assert_eq!(normalized[..4], rules[..4]);
        assert_eq!(normalized, once.normalized_entries());
        assert_eq!(
            indexed.addresses_for("example.test", 80).unwrap(),
            [
                "192.0.2.3".parse::<IpAddr>().unwrap(),
                "2001:db8::1".parse().unwrap()
            ]
        );
        assert_eq!(
            indexed.addresses_for("absent.test", 80).unwrap(),
            ["192.0.2.8".parse::<IpAddr>().unwrap()]
        );
        assert_eq!(
            indexed.addresses_for("[::ffff:192.0.2.1]", 80).unwrap(),
            ["192.0.2.6".parse::<IpAddr>().unwrap()]
        );
        for host in [
            "ExAmPle.test",
            "missing.test",
            "192.0.2.1",
            "[::ffff:192.0.2.1]",
            "::ffff:c000:201",
            "[::192.0.2.1]",
            "[::1]",
        ] {
            for port in [80, 443, 8080] {
                assert_eq!(
                    indexed.addresses_for(host, port),
                    once.addresses_for(host, port),
                    "{host}:{port}"
                );
            }
        }
    }

    #[test]
    fn entries_are_normalized_and_exact_matches_beat_wildcards() {
        let overrides = HostResolveOverrides::parse(&[
            " *:443:192.0.2.1 ".to_owned(),
            " example.test:443: 198.51.100.1, [2001:db8::1] ".to_owned(),
            " [2001:db8::2]:80: 203.0.113.1 ".to_owned(),
        ])
        .unwrap();

        assert_eq!(
            overrides.normalized_entries(),
            [
                "*:443:192.0.2.1",
                "example.test:443:198.51.100.1,[2001:db8::1]",
                "[2001:db8::2]:80:203.0.113.1",
            ]
        );
        assert_eq!(
            overrides.addresses_for("EXAMPLE.TEST", 443).unwrap(),
            [
                "198.51.100.1".parse::<IpAddr>().unwrap(),
                "2001:db8::1".parse::<IpAddr>().unwrap(),
            ]
        );
        assert_eq!(
            overrides.addresses_for("other.test", 443).unwrap(),
            ["192.0.2.1".parse::<IpAddr>().unwrap()]
        );
        assert_eq!(overrides.addresses_for("example.test", 80), None);
    }

    #[test]
    fn equivalent_ipv6_literals_match_the_last_exact_override() {
        let overrides = HostResolveOverrides::parse(&[
            "[2001:db8::1]:80:203.0.113.1".to_owned(),
            "[2001:0db8:0:0:0:0:0:0001]:80:203.0.113.2".to_owned(),
            "*:80:192.0.2.1".to_owned(),
        ])
        .unwrap();

        for host in ["[2001:db8::1]", "2001:db8::1", "[2001:0DB8::0001]"] {
            assert_eq!(
                overrides.addresses_for(host, 80),
                Some(&["203.0.113.2".parse::<IpAddr>().unwrap()][..]),
                "host {host}"
            );
        }
        assert_eq!(
            overrides.addresses_for("[2001:db8::2]", 80).unwrap(),
            ["192.0.2.1".parse::<IpAddr>().unwrap()]
        );
        assert_eq!(overrides.addresses_for("[2001:db8::1]", 443), None);
    }

    #[test]
    fn ipv6_overrides_distinguish_mapped_compatible_and_ipv4_hosts() {
        let overrides = HostResolveOverrides::parse(&[
            "[::ffff:192.0.2.1]:80:203.0.113.1".to_owned(),
            "[::c000:201]:80:203.0.113.2".to_owned(),
        ])
        .unwrap();

        assert_eq!(
            overrides.addresses_for("[::ffff:c000:201]", 80).unwrap(),
            ["203.0.113.1".parse::<IpAddr>().unwrap()]
        );
        assert_eq!(
            overrides.addresses_for("::192.0.2.1", 80).unwrap(),
            ["203.0.113.2".parse::<IpAddr>().unwrap()]
        );
        assert_eq!(overrides.addresses_for("192.0.2.1", 80), None);
    }

    #[test]
    fn curl_prefix_syntax_is_rejected() {
        for entry in [
            "+example.test:443:93.184.216.34",
            "-example.test:443",
            "-example.test:443:93.184.216.34",
        ] {
            let error = HostResolveOverrides::parse(&[entry.to_owned()]).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("does not support `+` or `-` prefixes"),
                "{error:#}"
            );
        }
    }
}
