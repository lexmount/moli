use std::{
    net::{IpAddr, Ipv4Addr},
    sync::Arc,
};

use anyhow::{Result, bail};
use cidr::AnyIpCidr;

/// Admission policy for the concrete addresses a network transport may use.
///
/// Callers must apply this policy to every address returned by DNS before
/// installing that same, complete answer on the transport. Filtering a DNS
/// answer is deliberately not supported because doing so changes address
/// selection and fallback semantics.
#[derive(Debug, Clone, Default)]
pub struct NetworkAddressPolicy {
    block_private_networks: bool,
    block_cidrs: Vec<AnyIpCidr>,
    allowed_private_hosts: Arc<[url::Host]>,
}

impl NetworkAddressPolicy {
    pub fn new(block_private_networks: bool, block_cidrs: Vec<AnyIpCidr>) -> Self {
        Self {
            block_private_networks,
            block_cidrs,
            allowed_private_hosts: Arc::default(),
        }
    }

    pub fn with_allowed_private_hosts(mut self, hosts: Arc<[url::Host]>) -> Self {
        self.allowed_private_hosts = hosts;
        self
    }

    // The target is the URL of this hop, including for deferred DNS. An
    // exception for one hostname never follows its addresses to another host.
    fn allows_private_host(&self, target: &str) -> bool {
        !self.allowed_private_hosts.is_empty()
            && url::Url::parse(target).is_ok_and(|url| {
                url.host()
                    .is_some_and(|host| self.allowed_private_hosts.contains(&host.to_owned()))
            })
    }

    pub fn is_enforced(&self) -> bool {
        self.block_private_networks || !self.block_cidrs.is_empty()
    }

    pub fn check_addresses(&self, addresses: &[IpAddr], target: &str) -> Result<()> {
        for &address in addresses {
            self.check_address(address, target)?;
        }
        Ok(())
    }

    pub fn check_address(&self, address: IpAddr, target: &str) -> Result<()> {
        let embedded = embedded_ipv4(address).map(IpAddr::V4);
        let candidates = [Some(address), embedded].into_iter().flatten();
        if self.block_private_networks
            && candidates.clone().any(is_private_or_internal_ip)
            && !self.allows_private_host(target)
        {
            bail!("blocked private network address `{address}` for `{target}`");
        }
        if let Some(cidr) = self
            .block_cidrs
            .iter()
            .find(|cidr| candidates.clone().any(|ip| cidr.contains(&ip)))
        {
            bail!("blocked address `{address}` for `{target}` because it matches `{cidr}`");
        }
        Ok(())
    }
}

/// Only decode formats with a fixed IPv4 position. Local-use NAT64
/// prefixes can have different translation layouts (RFC 8215).
fn embedded_ipv4(address: IpAddr) -> Option<Ipv4Addr> {
    let IpAddr::V6(ip) = address else { return None };
    match ip.segments() {
        [0x64, 0xff9b, 0, 0, 0, 0, high, low] // RFC 6052 well-known prefix
        | [0x2002, high, low, ..] => Some(Ipv4Addr::from((u32::from(high) << 16) | u32::from(low))),
        _ if ip.is_unspecified() || ip.is_loopback() => None,
        _ => ip.to_ipv4(), // IPv4-mapped and IPv4-compatible
    }
}

fn is_private_or_internal_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ipv4) => {
            ipv4.is_private()
                || ipv4.is_loopback()
                || ipv4.is_link_local()
                || ipv4.is_documentation()
                || ipv4.is_multicast()
                || match ipv4.octets() {
                    // IANA designates two globally reachable anycasts in 192.0.0.0/24.
                    [192, 0, 0, 9 | 10] => false,
                    [0 | 240..=255, ..]
                    | [100, 64..=127, ..]
                    | [192, 0, 0, _]
                    | [192, 88, 99, _]
                    | [198, 18 | 19, ..] => true,
                    _ => false,
                }
        }
        IpAddr::V6(ipv6) => {
            ipv6.is_loopback()
                || ipv6.is_unspecified()
                || ipv6.is_multicast()
                || ipv6.is_unicast_link_local()
                || ipv6.is_unique_local()
                || matches!(
                    ipv6.segments(),
                    [0x64, 0xff9b, 1, ..] // local-use NAT64
                    | [0x100, 0, 0, 0 | 1, ..] // discard-only and dummy
                    | [0x2001, 0xdb8, ..] | [0x3fff, 0..=0x0fff, ..] // documentation
                    | [0x5f00, ..] // local SRv6 SIDs
                    | [0xfec0..=0xfeff, ..] // deprecated site-local
                )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_host_exceptions_are_exact_and_cannot_override_cidrs() {
        let hosts: Arc<[url::Host]> = ["MOCK.test", "127.0.0.1", "[::1]"]
            .map(|name| url::Host::parse(name).unwrap())
            .into();
        let policy = NetworkAddressPolicy::new(true, vec!["10.0.0.0/8".parse().unwrap()])
            .with_allowed_private_hosts(hosts);
        let local = "127.0.0.1".parse().unwrap();
        for url in [
            "http://mock.test:18080/",
            "ws://127.0.0.1/",
            "https://[::1]/",
        ] {
            let address = if url.contains("[::1]") {
                "::1".parse().unwrap()
            } else {
                local
            };
            policy.check_address(address, url).unwrap();
        }
        for url in [
            "http://sub.mock.test/",
            "http://mock.test@other.test/",
            "http://127.0.0.2/",
            "mock.test",
        ] {
            assert!(policy.check_address(local, url).is_err(), "{url}");
        }
        assert!(
            policy
                .check_addresses(
                    &[local, "::ffff:10.0.0.1".parse().unwrap()],
                    "wss://mock.test/"
                )
                .is_err()
        );
    }

    #[test]
    fn private_policy_rejects_ipv4_mapped_loopback() {
        let policy = NetworkAddressPolicy::new(true, Vec::new());

        let error = policy
            .check_address("::ffff:127.0.0.1".parse().unwrap(), "wss://example.test/")
            .expect_err("mapped loopback must be private");

        assert!(
            error
                .to_string()
                .contains("blocked private network address")
        );
    }

    #[test]
    fn private_policy_checks_special_use_prefixes_and_their_boundaries() {
        let policy = NetworkAddressPolicy::new(true, Vec::new());
        for address in [
            "0.1.2.3",
            "192.0.0.8",
            "192.0.0.11",
            "192.88.99.1",
            "255.255.255.255",
            "64:ff9b:1:abcd::1",
            "64:ff9b:1::808:808",
            "100::1",
            "100:0:0:1::1",
            "fec0::1",
            "feff::1",
            "3fff:fff::1",
            "5f00::1",
        ] {
            let ip = address.parse().unwrap();
            assert!(policy.check_address(ip, address).is_err(), "{address}");
            assert!(
                NetworkAddressPolicy::default()
                    .check_address(ip, address)
                    .is_ok()
            );
        }
        for address in [
            "192.0.0.9",
            "192.0.0.10",
            "192.88.100.1",
            "3fff:1000::1",
            "2606:4700:4700::1111",
            "64:ff9b::808:808",
            "2002:808:808::1",
        ] {
            policy
                .check_address(address.parse().unwrap(), address)
                .unwrap();
        }
    }

    #[test]
    fn private_and_cidr_policies_check_both_address_families() {
        let private = NetworkAddressPolicy::new(true, Vec::new());
        let block =
            |network: &str| NetworkAddressPolicy::new(false, vec![network.parse().unwrap()]);
        let ipv4 = block("10.0.0.0/8");
        for address in [
            "::10.0.0.1",
            "::ffff:10.0.0.1",
            "64:ff9b::a00:1",
            "2002:a00:1::1",
        ] {
            let ip = address.parse().unwrap();
            assert!(private.check_address(ip, address).is_err(), "{address}");
            assert!(ipv4.check_address(ip, address).is_err(), "{address}");
        }
        let public = "64:ff9b::808:808".parse().unwrap();
        assert!(ipv4.check_address(public, "test").is_ok());
        assert!(block("64:ff9b::/96").check_address(public, "test").is_err());
        assert!(
            block("0.0.0.0/8")
                .check_address("::1".parse().unwrap(), "test")
                .is_ok()
        );
    }

    #[test]
    fn every_address_must_pass_policy() {
        let policy = NetworkAddressPolicy::new(true, Vec::new());

        let error = policy
            .check_addresses(
                &[
                    "93.184.216.34".parse().unwrap(),
                    "127.0.0.1".parse().unwrap(),
                ],
                "https://example.test/",
            )
            .expect_err("one private answer must reject the complete DNS result");

        assert!(error.to_string().contains("127.0.0.1"));
    }

    #[test]
    fn ipv4_cidr_rejects_an_ipv4_mapped_ipv6_address() {
        let policy = NetworkAddressPolicy::new(
            false,
            vec!["198.18.0.0/15".parse().expect("test CIDR should parse")],
        );

        let error = policy
            .check_address(
                "::ffff:198.18.0.1".parse().unwrap(),
                "https://example.test/",
            )
            .expect_err("mapped IPv4 must be checked against IPv4 CIDRs");

        assert!(error.to_string().contains("198.18.0.0/15"));
    }
}
