//! RFC 8484 wire queries. Only the transport knows how to send an HTTPS POST.
//! Neither service hints nor HTTPS aliases can supply connection addresses.
use std::{
    collections::HashSet,
    net::IpAddr,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Result, bail, ensure};
use hickory_proto::{
    op::{Message, MessageType, OpCode, Query, ResponseCode},
    rr::{
        DNSClass, Name, RData, Record, RecordType,
        rdata::svcb::{SvcParamKey, SvcParamValue},
    },
    serialize::binary::{BinDecodable, BinDecoder},
};

use crate::{DnsAnswer, DnsTarget};

#[cfg(test)]
mod tests;

/// All inputs that can change the answer within a runtime partition. Do not
/// derive Debug: the resolver URL can contain a private path or query string.
#[derive(PartialEq, Eq, Hash)]
pub struct DohQuery {
    pub resolver: Arc<str>,
    pub bootstrap: Arc<[IpAddr]>,
    pub ca_cert: Option<PathBuf>,
    pub pinned: Option<Arc<[IpAddr]>>,
    pub https_record: bool,
}

#[derive(Default)]
pub struct DohResponse {
    pub wire: Vec<u8>,
    pub age: u32,
    pub max_age: Option<u32>,
}

impl DohQuery {
    pub(crate) fn resolve(
        &self,
        target: &DnsTarget,
        mut exchange: impl FnMut(&[u8]) -> Result<DohResponse>,
    ) -> Result<DnsAnswer> {
        let start = Instant::now();
        let mut ttl = u32::MAX;
        let mut host = Name::from_ascii(target.host())?;
        host.set_fqdn(true);
        let mut address_owners = HashSet::new();
        let addresses = if let Some(pinned) = &self.pinned {
            pinned.clone()
        } else {
            // A family with NOERROR/NODATA is fine. Never install a partial
            // address set when one of the two lookups failed.
            let mut addresses = Vec::new();
            let mut seen = HashSet::new();
            for ty in [RecordType::A, RecordType::AAAA] {
                for rr in records(host.clone(), ty, &mut exchange, &mut ttl)? {
                    let ip = match rr.data {
                        RData::A(addr) => IpAddr::V4(addr.0),
                        RData::AAAA(addr) => IpAddr::V6(addr.0),
                        _ => bail!("invalid DoH address record for {ty}"),
                    };
                    if self.https_record {
                        address_owners.insert(rr.name);
                    }
                    if seen.insert(ip) {
                        addresses.push(ip);
                    }
                }
            }
            Arc::from(addresses)
        };
        ensure!(!addresses.is_empty(), "DoH returned no addresses");
        let ech_config = if self.https_record {
            let name = match target.port() {
                443 => host.clone(),
                port => Name::from_ascii(format!("_{port}._https.{}", host.to_ascii()))?,
            };
            match records(name, RecordType::HTTPS, &mut exchange, &mut ttl) {
                Ok(answers) => select_ech(&answers, &host, &address_owners, target.port()),
                // The caller decides if missing ECH is fatal. Do not cache a
                // transient HTTPS lookup failure as lack of ECH support.
                Err(_) => {
                    ttl = 0;
                    None
                }
            }
        } else {
            None
        };
        Ok(DnsAnswer {
            addresses,
            ech_config,
            ttl: Duration::from_secs(ttl.into()).saturating_sub(start.elapsed()),
        })
    }
}

/// A combined entry also caches the absence of a family or HTTPS record.
/// Without an applicable SOA, use the other results only for this request.
/// RFC 2308 §5 caps negative caching at the lesser of SOA TTL and MINIMUM.
fn negative_ttl(response: &Message, name: &Name) -> u32 {
    response
        .authorities
        .iter()
        .filter_map(|rr| {
            let RData::SOA(soa) = &rr.data else {
                return None;
            };
            (rr.dns_class == DNSClass::IN && rr.name.zone_of(name))
                .then_some(rr.ttl.min(soa.minimum))
        })
        .min()
        .unwrap_or_default()
}

/// Follow a bounded alias chain, including records in the same response.
/// Only accept IN answers belonging to the current name and question.
fn records(
    mut name: Name,
    ty: RecordType,
    exchange: &mut impl FnMut(&[u8]) -> Result<DohResponse>,
    ttl: &mut u32,
) -> Result<Vec<Record>> {
    let mut visited = HashSet::new();
    loop {
        let mut request = Message::new(0, MessageType::Query, OpCode::Query);
        request.metadata.recursion_desired = true;
        request.add_query(Query::query(name.clone(), ty));
        let DohResponse { wire, age, max_age } = exchange(&request.to_vec()?)?;
        if let Some(max_age) = max_age {
            *ttl = (*ttl).min(max_age.saturating_sub(age));
        }
        let mut decoder = BinDecoder::new(&wire);
        let response = Message::read(&mut decoder)?;
        let meta = &response.metadata;
        ensure!(
            decoder.is_empty()
                && meta.id == 0
                && meta.message_type == MessageType::Response
                && meta.op_code == OpCode::Query
                && !meta.truncation
                && response.queries == request.queries,
            "invalid or mismatched DoH response for {ty}"
        );
        ensure!(
            meta.response_code == ResponseCode::NoError,
            "DoH {ty} returned {}",
            meta.response_code
        );
        loop {
            visited.insert(name.clone());
            let mut alias = None;
            let mut answers = Vec::new();
            for record in response
                .answers
                .iter()
                .filter(|r| r.name == name && r.dns_class == DNSClass::IN)
            {
                match &record.data {
                    RData::CNAME(to) => {
                        ensure!(alias.is_none_or(|n| n == to.0), "conflicting DoH aliases");
                        alias = Some(to.0.clone());
                    }
                    RData::HTTPS(s) if ty == RecordType::HTTPS && s.svc_priority == 0 => {
                        if s.target_name.is_root() {
                            *ttl = (*ttl).min(record.ttl.saturating_sub(age));
                            return Ok(Vec::new());
                        }
                        alias = Some(s.target_name.clone());
                    }
                    _ if record.record_type() == ty => answers.push(record.clone()),
                    _ => continue,
                }
                *ttl = (*ttl).min(record.ttl.saturating_sub(age));
            }
            let Some(next) = alias else {
                if answers.is_empty() {
                    *ttl = (*ttl).min(negative_ttl(&response, &name).saturating_sub(age));
                }
                return Ok(answers);
            };
            if !answers.is_empty() && ty != RecordType::HTTPS {
                bail!("DoH returned a CNAME and addresses for the same name");
            }
            ensure!(!visited.contains(&next), "cyclic DoH alias");
            ensure!(visited.len() < 12, "too many DoH aliases");
            name = next;
            if !response
                .answers
                .iter()
                .any(|r| r.name == name && r.dns_class == DNSClass::IN)
            {
                break;
            }
        }
    }
}

/// Use the preferred compatible service for this origin. We do not change
/// the target, port or transport based on a service binding.
fn select_ech(
    records: &[Record],
    host: &Name,
    address_owners: &HashSet<Name>,
    port: u16,
) -> Option<Arc<[u8]>> {
    let service = records
        .iter()
        .filter_map(|record| {
            let RData::HTTPS(service) = &record.data else {
                return None;
            };
            // In ServiceMode "." denotes this RR's owner, even after an
            // HTTPS alias or CNAME (RFC 9460 §2.5.2).
            let target = if service.target_name.is_root() {
                &record.name
            } else {
                &service.target_name
            };
            // One ECH config applies to every address curl can try. A
            // canonical target must own all nonempty families. An explicit
            // address pin establishes only the original host.
            (target == host || (address_owners.len() == 1 && address_owners.contains(target)))
                .then_some(service)
        })
        .filter(|s| compatible_params(&s.svc_params, port))
        .min_by_key(|s| s.svc_priority)?;
    service.svc_params.iter().find_map(|(_, p)| match p {
        SvcParamValue::EchConfigList(list) if !list.0.is_empty() => {
            Some(Arc::from(list.0.as_slice()))
        }
        _ => None,
    })
}

fn compatible_params(params: &[(SvcParamKey, SvcParamValue)], port: u16) -> bool {
    params.iter().all(|(_, value)| match value {
        SvcParamValue::Port(other) => *other == port,
        SvcParamValue::Mandatory(keys) => keys.0.iter().all(|key| {
            matches!(
                key,
                SvcParamKey::EchConfigList | SvcParamKey::Port | SvcParamKey::Alpn
            ) && params.iter().any(|(k, _)| k == key)
        }),
        SvcParamValue::NoDefaultAlpn => params.iter().any(|(_, v)| {
            matches!(v, SvcParamValue::Alpn(a) if a.0.iter().any(|s| matches!(s.as_str(), "h2" | "http/1.1")))
        }),
        _ => true,
    })
}
