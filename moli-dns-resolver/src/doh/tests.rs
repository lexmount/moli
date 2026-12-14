use std::{
    net::Ipv4Addr,
    num::NonZeroUsize,
    sync::atomic::{AtomicUsize, Ordering},
};

use hickory_proto::rr::rdata::{A, AAAA, CNAME, SOA};

use super::*;
use crate::{DnsCachePartition, DnsResolverService};

mod https;

fn query() -> DohQuery {
    DohQuery {
        resolver: "https://resolver.test/query".into(),
        bootstrap: Arc::from([IpAddr::from([192, 0, 2, 1])]),
        ca_cert: None,
        pinned: None,
        https_record: false,
    }
}

fn reply(response: &Message) -> Result<DohResponse> {
    Ok(DohResponse {
        wire: response.to_vec()?,
        ..Default::default()
    })
}

fn address(name: Name) -> Record {
    Record::from_rdata(name, 60, RData::A(A(Ipv4Addr::LOCALHOST)))
}

fn soa(zone: &str, ttl: u32, minimum: u32) -> Record {
    let data = SOA::new(Name::root(), Name::root(), 1, 60, 60, 60, minimum);
    Record::from_rdata(Name::from_ascii(zone).unwrap(), ttl, RData::SOA(data))
}

#[test]
fn empty_family_is_usable_but_limits_the_combined_cache_entry() -> Result<()> {
    for (authority, expected) in [
        (None, 0),
        (Some(soa("other.test.", 40, 30)), 0),
        (Some(soa("test.", 40, 30)), 25),
        (Some(soa("origin.test.", 20, 30)), 15),
        (Some(soa("test.", 4, 30)), 0),
    ] {
        let answer = query().resolve(&DnsTarget::new("origin.test", 80), |wire| {
            let mut response = Message::from_vec(wire)?.into_response();
            let q = &response.queries[0];
            if q.query_type == RecordType::A {
                response.add_answer(address(q.name.clone()));
            } else if let Some(rr) = &authority {
                response.add_authority(rr.clone());
            }
            Ok(DohResponse {
                age: 5,
                ..reply(&response)?
            })
        })?;
        assert_eq!(&*answer.addresses, &[IpAddr::V4(Ipv4Addr::LOCALHOST)]);
        assert!(answer.ttl <= Duration::from_secs(expected), "{authority:?}");
        assert!(
            answer.ttl >= Duration::from_secs(expected.saturating_sub(1)),
            "{authority:?}"
        );
    }
    Ok(())
}

#[test]
fn retains_all_distinct_answers_including_ipv6_only_and_honors_zero_ttl() -> Result<()> {
    let v6 = std::net::Ipv6Addr::LOCALHOST;
    for dual in [false, true] {
        let answer = query().resolve(&DnsTarget::new("origin.test", 443), |wire| {
            let mut response = Message::from_vec(wire)?.into_response();
            let q = response.queries[0].clone();
            if q.query_type == RecordType::AAAA {
                response.add_answer(Record::from_rdata(q.name, 0, RData::AAAA(AAAA(v6))));
            } else if dual {
                response.add_answer(address(q.name.clone()));
                response.add_answer(address(q.name.clone()));
                response.add_answer(Record::from_rdata(
                    q.name.clone(),
                    60,
                    RData::A(A(Ipv4Addr::from([192, 0, 2, 2]))),
                ));
                let mut other_class =
                    Record::from_rdata(q.name.clone(), 60, RData::A(A(Ipv4Addr::UNSPECIFIED)));
                other_class.dns_class = DNSClass::CH;
                response.add_answer(other_class);
                response.add_additional(Record::from_rdata(
                    q.name,
                    60,
                    RData::A(A(Ipv4Addr::BROADCAST)),
                ));
            } else {
                response.add_authority(soa("test.", 60, 60));
            }
            reply(&response)
        })?;
        let mut expected = Vec::new();
        if dual {
            expected.extend([
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                IpAddr::from([192, 0, 2, 2]),
            ]);
        }
        expected.push(IpAddr::V6(v6));
        assert_eq!(answer.addresses.as_ref(), expected);
        assert!(answer.ttl.is_zero());
    }
    Ok(())
}

#[test]
fn follows_cnames_and_limits_ttl_by_each_dns_and_http_response() -> Result<()> {
    let target = DnsTarget::new("origin.test", 443);
    for (max_age, expected) in [(None, 8), (Some(5), 3), (Some(0), 0)] {
        let answer = query().resolve(&target, |wire| {
            let mut response = Message::from_vec(wire)?.into_response();
            let q = response.queries[0].clone();
            let alias = Name::from_ascii("alias.test.")?;
            if q.query_type == RecordType::A {
                response.add_answer(Record::from_rdata(
                    q.name,
                    10,
                    RData::CNAME(CNAME(alias.clone())),
                ));
                response.add_answer(address(alias));
                response.add_answer(Record::from_rdata(
                    Name::from_ascii("other.test.")?,
                    0,
                    RData::A(A(Ipv4Addr::UNSPECIFIED)),
                ));
            } else {
                response.add_authority(soa("test.", 60, 60));
            }
            Ok(DohResponse {
                age: 2,
                max_age,
                ..reply(&response)?
            })
        })?;
        assert_eq!(&*answer.addresses, &[IpAddr::V4(Ipv4Addr::LOCALHOST)]);
        assert!(answer.ttl <= Duration::from_secs(expected));
        assert!(answer.ttl >= Duration::from_secs(expected.saturating_sub(1)));
    }
    Ok(())
}

#[test]
fn follows_mixed_case_cnames_across_packets_and_ignores_unknown_types() -> Result<()> {
    use hickory_proto::rr::rdata::NULL;

    // Firefox test_follow_cnames_same_response, test_trr_casing and
    // ignoreUnknownTypes. Exercise both a complete chain and a follow-up.
    for split in [false, true] {
        let mut questions = Vec::new();
        let mut ttl = u32::MAX;
        let origin = Name::from_ascii("origin.test.")?;
        let answers = records(
            origin.clone(),
            RecordType::A,
            &mut |wire| {
                let mut response = Message::from_vec(wire)?.into_response();
                let q = response.queries[0].name.clone();
                questions.push(q.to_lowercase().to_ascii());
                assert!(questions.len() <= 2);
                if q == origin {
                    let unknown = RData::Unknown {
                        code: RecordType::Unknown(65400),
                        rdata: NULL::with(vec![1, 2]),
                    };
                    response.add_answer(Record::from_rdata(q.clone(), 0, unknown));
                    let alias = Name::from_ascii("SERVICE.test.")?;
                    response.add_answer(Record::from_rdata(q, 45, RData::CNAME(CNAME(alias))));
                    if split {
                        return reply(&response);
                    }
                }
                // Reverse wire order and vary the case at every hop.
                response.add_answer(address(Name::from_ascii("last.test.")?));
                for (from, to, ttl) in [
                    ("link.TEST.", "LAST.test.", 40),
                    ("service.test.", "Link.test.", 15),
                ] {
                    response.add_answer(Record::from_rdata(
                        Name::from_ascii(from)?,
                        ttl,
                        RData::CNAME(CNAME(Name::from_ascii(to)?)),
                    ));
                }
                reply(&response)
            },
            &mut ttl,
        )?;
        assert_eq!(
            questions,
            &["origin.test.", "service.test."][..if split { 2 } else { 1 }]
        );
        assert_eq!(answers, [address(Name::from_ascii("last.test.")?)]);
        assert_eq!(ttl, 15);
    }
    Ok(())
}

#[test]
fn rejects_mismatched_truncated_and_cyclic_answers() {
    for case in [
        "id",
        "question",
        "type",
        "class",
        "missing",
        "extra",
        "query",
        "opcode",
        "truncated",
        "trailing",
        "short",
        "cycle",
        "conflict",
        "nxdomain",
    ] {
        let mut ttl = u32::MAX;
        let result = records(
            Name::from_ascii("origin.test.").unwrap(),
            RecordType::A,
            &mut |wire| {
                let mut response = Message::from_vec(wire)?.into_response();
                let host = response.queries[0].name.clone();
                response.add_answer(address(host.clone()));
                match case {
                    "id" => response.metadata.id += 1,
                    "question" => response.queries[0].name = Name::from_ascii("other.test.")?,
                    "type" => response.queries[0].query_type = RecordType::AAAA,
                    "class" => response.queries[0].query_class = DNSClass::CH,
                    "missing" => response.queries.clear(),
                    "extra" => response.queries.push(response.queries[0].clone()),
                    "query" => response.metadata.message_type = MessageType::Query,
                    "opcode" => response.metadata.op_code = OpCode::Status,
                    "nxdomain" => response.metadata.response_code = ResponseCode::NXDomain,
                    "truncated" => response.metadata.truncation = true,
                    "trailing" | "short" => {
                        let mut resp = reply(&response)?;
                        if case == "trailing" {
                            resp.wire.push(0);
                        } else {
                            resp.wire.pop();
                        }
                        return Ok(resp);
                    }
                    "cycle" => response.answers[0].data = RData::CNAME(CNAME(host)),
                    "conflict" => {
                        response.add_answer(Record::from_rdata(
                            host,
                            10,
                            RData::CNAME(CNAME(Name::from_ascii("alias.test.")?)),
                        ));
                    }
                    _ => unreachable!(),
                }
                reply(&response)
            },
            &mut ttl,
        );
        assert!(result.is_err(), "{case}");
    }
}

#[test]
fn bounds_alias_chains_across_multiple_responses() {
    for cycle in [false, true] {
        let mut calls = 0;
        let result = query().resolve(&DnsTarget::new("origin.test", 443), |wire| {
            let mut response = Message::from_vec(wire)?.into_response();
            calls += 1;
            assert!(calls <= 12, "query sent beyond the alias limit");
            let next = if cycle && calls == 2 {
                Name::from_ascii("ORIGIN.TEST.")?
            } else {
                Name::from_ascii(format!("alias{calls}.test."))?
            };
            response.add_answer(Record::from_rdata(
                response.queries[0].name.clone(),
                10,
                RData::CNAME(CNAME(next)),
            ));
            reply(&response)
        });
        assert!(result.unwrap_err().to_string().contains("alias"));
        assert_eq!(calls, if cycle { 2 } else { 12 });
    }
}

#[test]
fn coalesces_in_flight_questions_and_separates_resolver_inputs() -> Result<()> {
    let service = DnsResolverService::new(
        NonZeroUsize::MIN,
        Duration::from_secs(60),
        Arc::new(|_| Ok(Arc::from([IpAddr::from([192, 0, 2, 100])]))),
    )?;
    let partition = DnsCachePartition::fresh();
    let target = DnsTarget::new("origin.test", 443);
    let (release, wait) = crossbeam_channel::bounded(1);
    let (send, results) = crossbeam_channel::unbounded();
    let count = Arc::new(AtomicUsize::new(0));
    let submit = |query| {
        let count = count.clone();
        let wait = wait.clone();
        let send = send.clone();
        service.resolve_doh(
            partition,
            target.clone(),
            query,
            move |wire| {
                if count.fetch_add(1, Ordering::SeqCst) == 0 {
                    wait.recv_timeout(Duration::from_secs(5))?;
                }
                let mut response = Message::from_vec(wire)?.into_response();
                let q = &response.queries[0];
                if q.query_type == RecordType::A {
                    response.add_answer(address(q.name.clone()));
                } else {
                    response.add_authority(soa("test.", 60, 60));
                }
                reply(&response)
            },
            move |answer| send.send(answer).unwrap(),
        );
    };
    let receive = || {
        let answer = results
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert_eq!(&*answer.addresses, &[IpAddr::V4(Ipv4Addr::LOCALHOST)]);
    };
    submit(query());
    submit(query());
    release.send(())?;
    receive();
    receive();
    submit(query());
    receive();
    assert_eq!(count.load(Ordering::SeqCst), 2);
    for variant in [
        DohQuery {
            resolver: "https://resolver.test/second".into(),
            ..query()
        },
        DohQuery {
            ca_cert: Some("other.pem".into()),
            ..query()
        },
        DohQuery {
            bootstrap: Arc::from([IpAddr::from([192, 0, 2, 3])]),
            ..query()
        },
    ] {
        submit(variant);
        receive();
    }
    assert_eq!(count.load(Ordering::SeqCst), 8);
    let (send, result) = crossbeam_channel::bounded(1);
    service.resolve(partition, target, move |answer| send.send(answer).unwrap());
    assert_eq!(
        result.recv_timeout(Duration::from_secs(5))?.unwrap()[0],
        IpAddr::from([192, 0, 2, 100])
    );
    Ok(())
}
