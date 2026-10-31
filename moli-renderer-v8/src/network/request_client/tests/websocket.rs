use super::*;
use moli_websocket::{Event, spawn_connection, test_support::test_websocket_context};

#[test]
fn websocket_response_cookies_follow_handshake_same_site_and_partition() -> Result<()> {
    use moli_cookie_jar::{StoredCookieSetRejectionReason, StoredCookieSetStatus};

    let client = ResourceRequestClient::new(&FetchConfig::default())?;
    let socket = Url::parse("wss://socket.test/chat")?;
    let url = moli_websocket::websocket_cookie_url(&socket);
    let embedder = Url::parse("https://embedder.test/")?;
    let cross_site =
        NetworkCookieRequestContext::subresource("GET").with_initiator_url(&url, &embedder);
    let same_site = NetworkCookieRequestContext::subresource("GET").with_initiator_url(&url, &url);
    let headers = [
        "strict=1; SameSite=Strict; Secure",
        "lax=1; SameSite=Lax; Secure",
        "default=1; Secure",
        "chip=1; SameSite=None; Secure; Partitioned",
    ]
    .map(|value| ("Set-Cookie".to_owned(), value.as_bytes().to_vec()));

    let reports = client.store_websocket_response_cookies(&socket, &headers, &cross_site);
    assert_eq!(reports.len(), 4);
    for (report, reason) in reports.iter().zip([
        StoredCookieSetRejectionReason::SameSiteStrict,
        StoredCookieSetRejectionReason::SameSiteLax,
        StoredCookieSetRejectionReason::SameSiteUnspecifiedTreatedAsLax,
    ]) {
        assert_eq!(report.status, StoredCookieSetStatus::Rejected(reason));
    }
    assert!(reports[3].is_accepted());
    let store = client.cookie_store();
    assert_eq!(
        cookie_header_for_request(&store, &url, cross_site)?.as_deref(),
        Some("chip=1")
    );
    assert_eq!(
        cookie_header_for_request(&store, &url, same_site.clone())?,
        None
    );

    let reports = client.store_websocket_response_cookies(&socket, &headers, &same_site);
    assert_eq!(reports.len(), 4);
    assert!(reports.iter().all(|report| report.is_accepted()));
    Ok(())
}

#[tokio::test]
async fn page_and_worker_websocket_connectors_follow_resource_runtime_owner() -> Result<()> {
    // Opening handshakes to one endpoint serialize. Use distinct ports so both
    // page and worker have a live pending socket when their shared owner drops.
    let listeners = [
        TcpListener::bind("127.0.0.1:0").await?,
        TcpListener::bind("127.0.0.1:0").await?,
    ];
    let owner = ResourceRequestClient::new(&FetchConfig::default())?;
    let page = owner.fork_with_isolated_page_network_policy();
    let worker = page.fork_with_isolated_worker_network_policy();
    let mut connections = Vec::new();
    let mut peers = Vec::new();
    for (index, client) in [&page, &worker].into_iter().enumerate() {
        let listener = &listeners[index];
        let url = format!("ws://{}/pending", listener.local_addr()?);
        let context = test_websocket_context();
        let (events, incoming) = tokio::sync::mpsc::channel(8);
        let connection = spawn_connection(
            client.websocket_connector(),
            3000 + index as u64,
            url,
            Vec::new(),
            context,
            events,
        );
        let (mut peer, _) = timeout(Duration::from_secs(3), listener.accept()).await??;
        timeout(Duration::from_secs(3), async {
            let mut header = Vec::new();
            while !header.ends_with(b"\r\n\r\n") {
                header.push(peer.read_u8().await?);
            }
            anyhow::Ok(())
        })
        .await??;
        connections.push((connection, incoming));
        peers.push(peer);
    }
    drop(owner);
    for mut peer in peers {
        assert_eq!(
            timeout(Duration::from_secs(3), peer.read(&mut [0])).await??,
            0
        );
    }
    for (connection, mut events) in connections {
        assert!(matches!(
            timeout(Duration::from_secs(3), events.recv()).await?,
            Some(Event::Error { .. })
        ));
        assert!(matches!(
            timeout(Duration::from_secs(3), events.recv()).await?,
            Some(Event::Close { code: 1006, .. })
        ));
        assert!(connection.is_closed());
    }
    Ok(())
}
