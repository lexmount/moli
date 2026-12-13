use std::{
    net::Ipv4Addr,
    num::NonZeroUsize,
    sync::atomic::{AtomicUsize, Ordering},
};

use hickory_proto::rr::rdata::{A, CNAME, HTTPS, SVCB, svcb::EchConfigList};

use super::*;
use crate::{DnsCachePartition, DnsResolverService};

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

#[test]
fn follows_cnames_and_limits_ttl_by_each_dns_and_http_response() -> Result<()> {
    let target = DnsTarget::new("origin.test", 443);
    for (max_age, expected) in [(None, 8), (Some(5), 3), (Some(0), 0)] {
        let answer = query().resolve(&target, |wire| {
            let mut response = Message::from_vec(wire)?.into_response();
            let q = response.queries[0].clone();
            let alias = Name::from_ascii("alias.test.")?;
            response.add_answer(Record::from_rdata(
                q.name,
                10,
                RData::CNAME(CNAME(alias.clone())),
            ));
            if q.query_type == RecordType::A {
                response.add_answer(address(alias));
                response.add_answer(Record::from_rdata(
                    Name::from_ascii("other.test.")?,
                    0,
                    RData::A(A(Ipv4Addr::UNSPECIFIED)),
                ));
            } else {
                // NODATA at the end of the alias chain.
                response.answers.clear();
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
fn rejects_mismatched_truncated_and_cyclic_answers() {
    let target = DnsTarget::new("origin.test", 443);
    for case in ["id", "question", "truncated", "cycle"] {
        let result = query().resolve(&target, |wire| {
            let mut response = Message::from_vec(wire)?.into_response();
            let host = response.queries[0].name.clone();
            response.add_answer(address(host.clone()));
            match case {
                "id" => response.metadata.id += 1,
                "question" => response.queries[0].name = Name::from_ascii("other.test.")?,
                "truncated" => response.metadata.truncation = true,
                "cycle" => response.answers[0].data = RData::CNAME(CNAME(host)),
                _ => unreachable!(),
            }
            reply(&response)
        });
        assert!(result.is_err(), "{case}");
    }
}

#[test]
fn pinned_address_still_uses_https_alias_and_matching_service() -> Result<()> {
    let target = DnsTarget::new("origin.test", 8443);
    let pinned = Arc::from([IpAddr::V4(Ipv4Addr::LOCALHOST)]);
    let mut query = query();
    query.https_record = true;
    query.pinned = Some(Arc::clone(&pinned));
    let mut questions = Vec::new();
    let answer = query.resolve(&target, |wire| {
        let mut response = Message::from_vec(wire)?.into_response();
        let q = response.queries[0].clone();
        assert_eq!(q.query_type, RecordType::HTTPS);
        questions.push(q.name.to_ascii());
        let alias = Name::from_ascii("alias.test.")?;
        if q.name != alias {
            let rr = SVCB::new(0, alias, Vec::new());
            response.add_answer(Record::from_rdata(q.name, 10, RData::HTTPS(HTTPS(rr))));
        } else {
            for (priority, port) in [(3, 8443), (1, 443), (2, 8443)] {
                let rr = SVCB::new(
                    priority,
                    Name::root(),
                    vec![
                        (SvcParamKey::Port, SvcParamValue::Port(port)),
                        (
                            SvcParamKey::EchConfigList,
                            SvcParamValue::EchConfigList(EchConfigList(vec![0, 1, priority as u8])),
                        ),
                    ],
                );
                response.add_answer(Record::from_rdata(
                    q.name.clone(),
                    60,
                    RData::HTTPS(HTTPS(rr)),
                ));
            }
        }
        reply(&response)
    })?;
    assert_eq!(questions, ["_8443._https.origin.test.", "alias.test."]);
    assert_eq!(answer.addresses, pinned);
    assert_eq!(answer.ech_config.as_deref(), Some([0, 1, 2].as_slice()));
    assert!(answer.ttl <= Duration::from_secs(10));
    Ok(())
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
