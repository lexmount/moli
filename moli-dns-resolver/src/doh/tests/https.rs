use hickory_proto::rr::rdata::{
    HTTPS, SVCB,
    svcb::{Alpn, EchConfigList, IpHint, Mandatory, Unknown},
};

use super::*;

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
            // The alias owner's own service has a better priority, but
            // the pin only covers services that point back to the origin.
            response.add_answer(service(&q.name, 1, Name::root(), vec![]));
            for (priority, port) in [(3, 8443), (1, 443), (2, 8443)] {
                response.add_answer(service(
                    &q.name,
                    priority,
                    Name::from_ascii("origin.test.")?,
                    vec![(SvcParamKey::Port, SvcParamValue::Port(port))],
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
fn service_target_must_cover_every_address_family() -> Result<()> {
    let origin = Name::from_ascii("origin.test.")?;
    let edge = Name::from_ascii("edge.test.")?;
    let other = Name::from_ascii("other.test.")?;
    let options = DohQuery {
        https_record: true,
        ..query()
    };
    // HTTPS resolves through a CNAME to edge.test. A service target of
    // "." must cover every address curl can try, including its fallback.
    for (v4, v6, target, usable) in [
        (&origin, None, Name::root(), false),
        (&edge, None, Name::root(), true),
        (&edge, Some(&edge), Name::root(), true),
        (&edge, Some(&other), Name::root(), false),
        (&other, Some(&edge), Name::root(), false),
        (&other, None, other.clone(), true),
        (&other, None, origin.clone(), true),
    ] {
        let answer = options.resolve(&DnsTarget::new("origin.test", 443), |wire| {
            let mut response = Message::from_vec(wire)?.into_response();
            let q = response.queries[0].clone();
            let owner = match q.query_type {
                RecordType::A => v4,
                RecordType::AAAA => {
                    let Some(owner) = v6 else {
                        response.add_authority(soa("test.", 30, 30));
                        return reply(&response);
                    };
                    owner
                }
                RecordType::HTTPS => &edge,
                ty => panic!("unexpected query {ty}"),
            };
            if owner != &q.name {
                response.add_answer(Record::from_rdata(
                    q.name,
                    30,
                    RData::CNAME(CNAME(owner.clone())),
                ));
            }
            response.add_answer(match q.query_type {
                RecordType::A => address(owner.clone()),
                RecordType::AAAA => Record::from_rdata(
                    owner.clone(),
                    60,
                    RData::AAAA(AAAA(std::net::Ipv6Addr::LOCALHOST)),
                ),
                _ => service(owner, 1, target.clone(), vec![]),
            });
            reply(&response)
        })?;
        assert_eq!(answer.addresses.len(), 1 + usize::from(v6.is_some()));
        assert_eq!(answer.ech_config.is_some(), usable, "{v4} {v6:?} {target}");
    }
    Ok(())
}

#[test]
fn dot_means_the_whole_record_owner_even_at_a_nondefault_port() -> Result<()> {
    let options = DohQuery {
        https_record: true,
        pinned: Some(Arc::from([IpAddr::V4(Ipv4Addr::LOCALHOST)])),
        ..query()
    };
    for (port, usable) in [(443, true), (8443, false)] {
        let answer = options.resolve(&DnsTarget::new("origin.test", port), |wire| {
            let mut response = Message::from_vec(wire)?.into_response();
            let q = &response.queries[0];
            assert_eq!(q.query_type, RecordType::HTTPS);
            response.add_answer(service(&q.name, 1, Name::root(), vec![]));
            reply(&response)
        })?;
        assert_eq!(answer.ech_config.is_some(), usable, "port {port}");
    }
    Ok(())
}

// Use the priority as an opaque config marker. Validating actual ECHConfigList
// contents belongs to the TLS handshake tests in moli-fetch.
fn service(
    owner: &Name,
    priority: u16,
    target: Name,
    mut params: Vec<(SvcParamKey, SvcParamValue)>,
) -> Record {
    params.push((
        SvcParamKey::EchConfigList,
        SvcParamValue::EchConfigList(EchConfigList(vec![0, 1, priority as u8])),
    ));
    params.sort_by_key(|(key, _)| u16::from(*key));
    let svc = SVCB::new(priority, target, params);
    Record::from_rdata(owner.clone(), 60, RData::HTTPS(HTTPS(svc)))
}

#[test]
fn selects_compatible_services_without_using_address_hints() -> Result<()> {
    use SvcParamKey as Key;
    use SvcParamValue as Value;
    let private = Key::Key(65401);
    let extra = (private, Value::Unknown(Unknown(vec![1])));
    let mandatory = |key| (Key::Mandatory, Value::Mandatory(Mandatory(vec![key])));
    let alpn = |protocol: &str| (Key::Alpn, Value::Alpn(Alpn(vec![protocol.to_owned()])));
    let no_default = (Key::NoDefaultAlpn, Value::NoDefaultAlpn);
    for (params, preferred) in [
        (vec![extra.clone()], true),
        (vec![mandatory(private), extra], false),
        (vec![mandatory(Key::Port)], false),
        (
            vec![mandatory(Key::Port), (Key::Port, Value::Port(443))],
            true,
        ),
        (vec![(Key::Port, Value::Port(8443))], false),
        (vec![alpn("h3"), no_default.clone()], false),
        (vec![alpn("h2"), no_default], true),
    ] {
        let options = DohQuery {
            https_record: true,
            ..query()
        };
        let answer = options.resolve(&DnsTarget::new("origin.test", 443), |wire| {
            let mut response = Message::from_vec(wire)?.into_response();
            let q = response.queries[0].clone();
            assert_eq!(q.name.to_ascii(), "origin.test.");
            match q.query_type {
                RecordType::A => {
                    response.add_answer(address(q.name));
                }
                RecordType::AAAA => {
                    response.add_authority(soa("test.", 30, 30));
                }
                RecordType::HTTPS => {
                    // Both compatible services advertise a different address.
                    let hint = (
                        Key::Ipv4Hint,
                        Value::Ipv4Hint(IpHint(vec![A::new(192, 0, 2, 80)])),
                    );
                    response.add_answer(service(&q.name, 3, Name::root(), vec![hint.clone()]));
                    response.add_answer(service(
                        &q.name,
                        1,
                        Name::from_ascii("other.test.")?,
                        vec![],
                    ));
                    let mut candidate = params.clone();
                    candidate.push(hint);
                    response.add_answer(service(&q.name, 2, q.name.clone(), candidate));
                }
                ty => panic!("unexpected query {ty}"),
            }
            reply(&response)
        })?;
        let expected = if preferred { 2 } else { 3 };
        assert_eq!(
            answer.ech_config.as_deref(),
            Some([0, 1, expected].as_slice()),
            "{params:?}"
        );
        assert_eq!(answer.addresses.as_ref(), [IpAddr::V4(Ipv4Addr::LOCALHOST)]);
    }
    Ok(())
}

#[test]
fn unsolicited_or_uncacheable_https_results_cannot_persist() -> Result<()> {
    let options = DohQuery {
        https_record: true,
        pinned: Some(Arc::from([IpAddr::from([192, 0, 2, 10])])),
        ..query()
    };
    for case in [
        "additional",
        "unrelated",
        "unavailable",
        "servfail",
        "nodata",
    ] {
        let answer = options.resolve(&DnsTarget::new("origin.test", 443), |wire| {
            let mut response = Message::from_vec(wire)?.into_response();
            let q = &response.queries[0];
            assert_eq!(q.query_type, RecordType::HTTPS);
            match case {
                "additional" => {
                    response.add_additional(service(&q.name, 1, Name::root(), vec![]));
                }
                "unrelated" => {
                    response.add_answer(service(
                        &Name::from_ascii("other.test.")?,
                        1,
                        Name::root(),
                        vec![],
                    ));
                }
                "unavailable" => {
                    let alias = SVCB::new(0, Name::root(), vec![]);
                    response.add_answer(Record::from_rdata(
                        q.name.clone(),
                        0,
                        RData::HTTPS(HTTPS(alias)),
                    ));
                }
                "servfail" => response.metadata.response_code = ResponseCode::ServFail,
                "nodata" => {}
                _ => unreachable!(),
            }
            reply(&response)
        })?;
        assert_eq!(
            answer.addresses.as_ref(),
            options.pinned.as_deref().unwrap()
        );
        assert_eq!(answer.ech_config, None, "{case}");
        assert!(answer.ttl.is_zero(), "{case}");
    }
    Ok(())
}
