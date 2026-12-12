use std::{
    borrow::Cow,
    collections::HashMap,
    net::{IpAddr, Ipv6Addr},
    sync::Arc,
};

use anyhow::{Context, Result, bail};

use crate::dns_adapter::curl_resolve_entry;

/// Parsed once at configuration time and shared by HTTP and WebSocket requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostResolveConfig(Arc<HostResolveConfigInner>);

#[derive(Debug, PartialEq, Eq)]
struct HostResolveConfigInner {
    entries: Vec<String>,
    overrides: Result<HostResolveOverrides, String>,
}

impl From<Vec<String>> for HostResolveConfig {
    fn from(entries: Vec<String>) -> Self {
        let overrides = HostResolveOverrides::parse(&entries).map_err(|error| format!("{error:#}"));
        Self(Arc::new(HostResolveConfigInner { entries, overrides }))
    }
}

impl Default for HostResolveConfig {
    fn default() -> Self {
        Vec::new().into()
    }
}

impl HostResolveConfig {
    pub fn entries(&self) -> &[String] {
        &self.0.entries
    }

    pub fn overrides(&self) -> Result<&HostResolveOverrides> {
        self.0
            .overrides
            .as_ref()
            .map_err(|error| anyhow::anyhow!("{error}"))
    }
}

// Small lists are faster to scan. The benchmark includes both a single port
// and WPT's many ports per host.
const INDEX_THRESHOLD: usize = 64;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostResolveOverrides {
    entries: Vec<HostResolveEntry>,
    // Keep entries in input order for normalized_entries. A borrowed key
    // avoids allocating on lookups of already lowercase URL hosts.
    index: HashMap<(u16, Cow<'static, str>), usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HostResolveEntry {
    // Keep the configured spelling for normalized_entries, but match IPv6 by value.
    host: String,
    ipv6: Option<Ipv6Addr>,
    port: u16,
    addresses: Vec<IpAddr>,
}

fn ipv6_literal(host: &str) -> Option<Ipv6Addr> {
    if host.contains(':') {
        host.parse().ok()
    } else {
        None
    }
}

fn lookup_key(host: &str, ipv6: Option<Ipv6Addr>) -> Cow<'_, str> {
    if let Some(ip) = ipv6 {
        Cow::Owned(ip.to_string())
    } else if host.bytes().any(|b| b.is_ascii_uppercase()) {
        Cow::Owned(host.to_ascii_lowercase())
    } else {
        Cow::Borrowed(host)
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
        let entries = entries
            .iter()
            .map(|entry| parse_entry(entry))
            .collect::<Result<Vec<_>>>()?;
        let mut index = HashMap::new();
        if entries.len() >= INDEX_THRESHOLD {
            index.reserve(entries.len());
            for (i, entry) in entries.iter().enumerate() {
                let key = lookup_key(&entry.host, entry.ipv6);
                // Later rules replace earlier ones for the same endpoint.
                index.insert((entry.port, Cow::Owned(key.into_owned())), i);
            }
        }
        Ok(Self { entries, index })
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
        if !self.index.is_empty() {
            let key = lookup_key(host, ipv6);
            let i = self
                .index
                .get(&(port, key))
                .or_else(|| self.index.get(&(port, Cow::Borrowed("*"))))?;
            return Some(&self.entries[*i].addresses);
        }
        let mut exact_match = None;
        let mut wildcard_match = None;
        for entry in &self.entries {
            if entry.port != port {
                continue;
            }
            if entry.host == "*" {
                wildcard_match = Some(entry.addresses.as_slice());
                continue;
            }
            let matches = match ipv6 {
                Some(ip) => entry.ipv6 == Some(ip),
                None => entry.host.eq_ignore_ascii_case(host),
            };
            if matches {
                exact_match = Some(entry.addresses.as_slice());
            }
        }
        exact_match.or(wildcard_match)
    }
}

pub fn validate_http_host_resolve_entries(entries: &[String]) -> Result<()> {
    entries
        .iter()
        .try_for_each(|entry| parse_entry(entry).map(drop))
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
    let mut addresses = Vec::new();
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
        host: host.to_owned(),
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
    fn indexed_and_small_lists_select_the_same_addresses() {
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
        let small = HostResolveOverrides::parse(&rules).unwrap();
        rules.extend((0..INDEX_THRESHOLD).map(|i| format!("extra{i}.test:80:127.0.0.1")));
        let large = HostResolveOverrides::parse(&rules).unwrap();
        assert!(small.index.is_empty());
        assert!(!large.index.is_empty());
        assert!(
            large
                .normalized_entries()
                .starts_with(&small.normalized_entries())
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
                    large.addresses_for(host, port),
                    small.addresses_for(host, port),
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
