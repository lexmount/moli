use super::*;
use crate::FetchCancelHandle;

fn origin(server: &ScriptedHttpServer) -> Result<Url> {
    let mut url = Url::parse(&server.url())?;
    url.set_host(Some("origin.invalid"))?;
    Ok(url)
}

fn client_for(credentials: &TlsCredentials, resolver: &Resolver) -> Result<FetchClient> {
    let mut config = credentials.fetch_config();
    resolver.configure(&mut config, None)?;
    config.set_network_blocking(false, vec!["::1/128".parse()?]);
    Ok(FetchClient::new(&config, new_shared_browser_cookie_store()))
}

#[tokio::test]
async fn empty_aaaa_without_soa_is_rechecked_before_another_request() -> Result<()> {
    let credentials = TlsCredentials::new()?;
    let resolver = Resolver::with_replies(&credentials, Replies::AddIpv6OnSecondLookup).await?;
    let client = client_for(&credentials, &resolver)?;
    let server =
        ScriptedHttpServer::spawn(vec![ScriptedResponse::ok("ok"), ScriptedResponse::ok("ok")]);
    let mut url = origin(&server)?;
    Transport::Raw
        .fetch(&client, Request::get(url.as_str())?)
        .await?;
    url.set_path("/again");
    let err = client.fetch(Request::get(url.as_str())?).await.unwrap_err();
    assert!(
        format!("{err:#}").contains("blocked address `::1`"),
        "{err:#}"
    );
    assert!(client.shutdown().is_clean());
    assert_eq!(resolver.queries.lock().len(), 4);
    assert_eq!(server.hits(), 1);
    server.shutdown();
    Ok(())
}

#[tokio::test]
async fn respects_http_freshness_on_cached_dns_answers() -> Result<()> {
    let credentials = TlsCredentials::new()?;
    for (headers, queries) in [
        ("Cache-Control: max-age=60\r\nAge: 1", 2),
        ("Cache-Control: public, No-Store", 4),
        ("Cache-Control: no-cache", 4),
        ("Cache-Control: max-age=5\r\nAge: 5", 4),
        ("Age: 30", 4),
    ] {
        let reply =
            format!("200 OK\r\nContent-Type: Application/DNS-Message; charset=binary\r\n{headers}");
        let resolver = Resolver::with_replies(&credentials, Replies::AddressHeaders(reply)).await?;
        let client = client_for(&credentials, &resolver)?;
        let server =
            ScriptedHttpServer::spawn(vec![ScriptedResponse::ok("ok"), ScriptedResponse::ok("ok")]);
        let mut url = origin(&server)?;
        for path in ["/one", "/two"] {
            url.set_path(path);
            Transport::Raw
                .fetch(&client, Request::get(url.as_str())?)
                .await?;
        }
        assert!(client.shutdown().is_clean());
        assert_eq!(server.hits(), 2);
        assert_eq!(resolver.queries.lock().len(), queries, "{headers}");
        server.shutdown();
    }
    Ok(())
}

#[tokio::test]
async fn accepts_chunked_dns_messages_without_a_content_length() -> Result<()> {
    let credentials = TlsCredentials::new()?;
    let resolver = Resolver::with_replies(&credentials, Replies::Chunked).await?;
    let client = client_for(&credentials, &resolver)?;
    let server = ScriptedHttpServer::spawn(vec![ScriptedResponse::ok("ok")]);
    Transport::Raw
        .fetch(&client, Request::get(origin(&server)?.as_str())?)
        .await?;
    assert!(client.shutdown().is_clean());
    assert_eq!(resolver.queries.lock().len(), 2);
    assert_eq!(server.hits(), 1);
    server.shutdown();
    Ok(())
}

#[tokio::test]
async fn doh_neither_sends_nor_stores_browser_cookies() -> Result<()> {
    let credentials = TlsCredentials::new()?;
    let headers =
        "200 OK\r\nContent-Type: application/dns-message\r\nSet-Cookie: from_dns=1; Path=/; Secure";
    let resolver =
        Resolver::with_replies(&credentials, Replies::AddressHeaders(headers.into())).await?;
    let mut config = credentials.fetch_config();
    resolver.configure(&mut config, None)?;
    config.push_default_request_header("X-Moli-Origin-Only", "test");
    let endpoint = Url::parse(&format!(
        "https://resolver.invalid:{}/dns-query",
        resolver.port
    ))?;
    let cookies = new_shared_browser_cookie_store();
    cookies.lock()?.store_response_headers(
        &endpoint,
        &[("set-cookie".into(), b"browser=1; Path=/; Secure".to_vec())],
    );
    let client = FetchClient::new(&config, cookies.clone());
    let server = ScriptedHttpServer::spawn(vec![ScriptedResponse::ok("ok")]);
    // The resolver rejects cookies and origin headers on both POSTs.
    // The second POST also checks for cookie replay within the easy handle.
    Transport::Raw
        .fetch(&client, Request::get(origin(&server)?.as_str())?)
        .await?;
    assert!(client.shutdown().is_clean());
    assert_eq!(resolver.queries.lock().len(), 2);
    assert_eq!(
        cookies.lock()?.cookie_header(&endpoint).as_deref(),
        Some("browser=1")
    );
    assert!(
        server.requests()[0]
            .to_ascii_lowercase()
            .contains("x-moli-origin-only: test")
    );
    server.shutdown();
    Ok(())
}

#[tokio::test]
async fn rejects_http_failures_and_wrong_media_even_with_valid_dns_bytes() -> Result<()> {
    let credentials = TlsCredentials::new()?;
    let server = ScriptedHttpServer::spawn(vec![ScriptedResponse::ok("ok")]);
    let url = origin(&server)?;
    // Redirects from the resolver must not cause a second HTTP request.
    let redirect = format!(
        "307 Temporary Redirect\r\nLocation: {}\r\nContent-Type: application/dns-message",
        server.url()
    );
    for (headers, cause) in [
        (
            "400 Bad Request\r\nContent-Type: application/dns-message",
            "DoH HTTP status 400",
        ),
        (
            "503 Unavailable\r\nContent-Type: application/dns-message",
            "DoH HTTP status 503",
        ),
        (&redirect, "DoH HTTP status 307"),
        ("200 OK", "invalid DoH response type"),
        (
            "200 OK\r\nContent-Type: text/html",
            "invalid DoH response type",
        ),
        (
            "200 OK\r\nContent-Type: application/dns-json",
            "invalid DoH response type",
        ),
    ] {
        let resolver =
            Resolver::with_replies(&credentials, Replies::AddressHeaders(headers.to_owned()))
                .await?;
        let client = client_for(&credentials, &resolver)?;
        let err = client.fetch(Request::get(url.as_str())?).await.unwrap_err();
        assert!(
            err.downcast_ref::<curl::Error>()
                .is_some_and(curl::Error::is_couldnt_resolve_host),
            "{err:#}"
        );
        assert!(format!("{err:#}").contains(cause), "{err:#}");
        assert_eq!(*resolver.queries.lock(), [("origin.invalid".into(), 1)]);
        assert!(client.shutdown().is_clean());
    }
    assert_eq!(server.hits(), 0);
    server.shutdown();
    Ok(())
}

#[tokio::test]
async fn redirect_target_gets_its_own_dns_and_address_check() -> Result<()> {
    let credentials = TlsCredentials::new()?;
    let resolver = Resolver::spawn(&credentials).await?;
    let client = client_for(&credentials, &resolver)?;
    let target = ScriptedHttpServer::spawn(vec![ScriptedResponse::ok("ok")]);
    let mut next = Url::parse(&target.url())?;
    next.set_host(Some("mixed.invalid"))?;
    let first = ScriptedHttpServer::spawn(vec![
        ScriptedResponse::status(302, "Found").with_header("Location", next.as_str()),
    ]);
    let err = client
        .fetch(Request::get(origin(&first)?.as_str())?)
        .await
        .unwrap_err();
    assert!(
        format!("{err:#}").contains("blocked address `::1`"),
        "{err:#}"
    );
    assert!(client.shutdown().is_clean());
    assert_eq!(first.hits(), 1);
    assert_eq!(target.hits(), 0);
    assert_eq!(
        *resolver.queries.lock(),
        [
            ("origin.invalid".into(), 1),
            ("origin.invalid".into(), 28),
            ("mixed.invalid".into(), 1),
            ("mixed.invalid".into(), 28)
        ]
    );
    first.shutdown();
    target.shutdown();
    Ok(())
}

#[tokio::test]
async fn cancelled_waiter_cannot_start_a_transfer_when_resolution_completes() -> Result<()> {
    let credentials = TlsCredentials::new()?;
    let started = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    let resolver = Resolver::with_replies(
        &credentials,
        Replies::PauseAddress {
            started: started.clone(),
            resume: resume.clone(),
        },
    )
    .await?;
    let server = ScriptedHttpServer::spawn(vec![ScriptedResponse::ok("ok")]);
    let mut url = origin(&server)?;
    let client = client_for(&credentials, &resolver)?;
    let cancel = FetchCancelHandle::new();
    let (sender, receiver) = tokio::sync::oneshot::channel();
    client.fetch_with_cancel_callback(
        Request::get(url.as_str())?,
        cancel.clone(),
        move |result| {
            let _ = sender.send(result);
        },
    )?;
    timeout(Duration::from_secs(3), started.notified()).await?;
    cancel.cancel();
    resume.notify_one();
    let error = timeout(Duration::from_secs(3), receiver)
        .await??
        .unwrap_err();
    assert!(format!("{error:#}").contains("cancelled"), "{error:#}");
    assert_eq!(server.hits(), 0);
    url.set_path("/survivor");
    Transport::Raw
        .fetch(&client, Request::get(url.as_str())?)
        .await?;
    assert!(client.shutdown().is_clean());
    assert_eq!(resolver.queries.lock().len(), 2);
    assert_eq!(server.hits(), 1);
    assert!(server.requests()[0].starts_with("GET /survivor "));
    server.shutdown();
    Ok(())
}

#[tokio::test]
async fn one_waiter_expiring_during_doh_does_not_cancel_its_peer() -> Result<()> {
    let credentials = TlsCredentials::new()?;
    let started = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    let resolver = Resolver::with_replies(
        &credentials,
        Replies::PauseAddress {
            started: started.clone(),
            resume: resume.clone(),
        },
    )
    .await?;
    let mut config = credentials.fetch_config();
    resolver.configure(&mut config, None)?;
    config.set_request_timeout_ms(500);
    let client = FetchClient::new(&config, new_shared_browser_cookie_store());
    let server = ScriptedHttpServer::spawn(vec![ScriptedResponse::ok("ok")]);
    let mut url = origin(&server)?;
    let submit = |request| -> Result<_> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        client.fetch_with_cancel_callback(request, FetchCancelHandle::new(), move |result| {
            let _ = sender.send(result);
        })?;
        Ok(receiver)
    };
    // Keep the worker blocked until one waiter has timed out. Both jobs
    // must share the same DNS lookup, while retaining independent deadlines.
    let first = submit(Request::get(url.as_str())?)?;
    timeout(Duration::from_secs(3), started.notified()).await?;
    url.set_path("/patient");
    let second =
        submit(Request::get(url.as_str())?.with_min_request_timeout(Duration::from_secs(5)))?;
    let error = timeout(Duration::from_secs(3), first).await??.unwrap_err();
    assert!(
        format!("{error:#}").contains("timed out while waiting for DNS"),
        "{error:#}"
    );
    assert_eq!(server.hits(), 0);
    resume.notify_one();
    assert_eq!(
        timeout(Duration::from_secs(3), second).await???.body_text(),
        "ok"
    );
    assert!(client.shutdown().is_clean());
    assert_eq!(resolver.queries.lock().len(), 2);
    assert_eq!(server.hits(), 1);
    assert!(server.requests()[0].starts_with("GET /patient "));
    server.shutdown();
    Ok(())
}

#[tokio::test]
async fn resolver_checks_its_own_hostname_even_when_origin_verification_is_disabled() -> Result<()>
{
    let credentials = TlsCredentials::new()?;
    let resolver = Resolver::spawn(&credentials).await?;
    let mut config = credentials.fetch_config();
    config.set_tls_verify_host(false);
    // The certificate chain is trusted, but its SANs exclude this name.
    let endpoint = Url::parse(&format!(
        "https://other.invalid:{}/dns-query",
        resolver.port
    ))?;
    config.set_http_host_resolve(vec![format!("other.invalid:{}:127.0.0.1", resolver.port)])?;
    config.set_dns_over_https(Some(DnsOverHttps::new(endpoint, None)?));
    let client = FetchClient::new(&config, new_shared_browser_cookie_store());
    let server = ScriptedHttpServer::spawn(vec![ScriptedResponse::ok("ok")]);
    let err = client
        .fetch(Request::get(origin(&server)?.as_str())?)
        .await
        .unwrap_err();
    assert!(
        format!("{err:#}").contains("DoH HTTPS request failed"),
        "{err:#}"
    );
    assert!(client.shutdown().is_clean());
    assert!(resolver.queries.lock().is_empty());
    assert_eq!(server.hits(), 0);
    server.shutdown();
    Ok(())
}

#[tokio::test]
async fn disabling_ech_resolves_only_addresses() -> Result<()> {
    let credentials = TlsCredentials::new()?;
    let resolver = Resolver::spawn(&credentials).await?;
    let mut config = credentials.fetch_config();
    resolver.configure(&mut config, Some(EchMode::Disabled))?;
    let server = TlsServer::spawn(&credentials).await?;
    let mut url = server.url.clone();
    url.set_host(Some("origin.invalid"))?;
    let client = FetchClient::new(&config, new_shared_browser_cookie_store());
    Transport::Raw
        .fetch(&client, Request::get(url.as_str())?)
        .await?;
    assert!(client.shutdown().is_clean());
    assert_eq!(server.requests.lock().len(), 1);
    assert_eq!(
        *resolver.queries.lock(),
        [("origin.invalid".into(), 1), ("origin.invalid".into(), 28)]
    );
    Ok(())
}

#[tokio::test]
async fn websocket_handshakes_use_the_checked_doh_address() -> Result<()> {
    use moli_curl::{
        ProxyRoute,
        websocket::{CurlWebSocketEvent, CurlWebSocketRequest},
    };

    let credentials = TlsCredentials::new()?;
    for scheme in ["ws", "wss"] {
        let resolver = Resolver::spawn(&credentials).await?;
        let mut config = credentials.fetch_config();
        resolver.configure(&mut config, None)?;
        let client = FetchClient::new(&config, new_shared_browser_cookie_store());
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let mut request =
            CurlWebSocketRequest::new(format!("{scheme}://origin.invalid:{port}/socket"));
        request.tls = config.tls_config().clone();
        let mut connection = client.handle().websocket_connector().connect_on_route(
            request,
            &ProxyRoute::Direct,
            &[],
        )?;
        let event = timeout(Duration::from_secs(5), async {
            let (socket, _) = listener.accept().await?;
            let event = if scheme == "wss" {
                let tls = credentials.acceptor.accept(socket).await?;
                let _peer = tokio_tungstenite::accept_async(tls).await?;
                connection.recv().await
            } else {
                let _peer = tokio_tungstenite::accept_async(socket).await?;
                connection.recv().await
            };
            Ok::<_, anyhow::Error>(event)
        })
        .await??;
        assert!(
            matches!(&event, Some(CurlWebSocketEvent::Handshake { result: Ok(()), response, .. })
            if response.starts_with(b"HTTP/1.1 101")),
            "{event:?}"
        );
        drop(connection);
        assert!(client.shutdown().is_clean());
        let mut expected = vec![("origin.invalid".into(), 1), ("origin.invalid".into(), 28)];
        if scheme == "wss" && cfg!(unix) {
            expected.push((format!("_{port}._https.origin.invalid"), 65));
        }
        assert_eq!(*resolver.queries.lock(), expected, "{scheme}");
    }
    Ok(())
}

#[tokio::test]
async fn remote_dns_proxy_receives_the_hostname_without_a_doh_query() -> Result<()> {
    let credentials = TlsCredentials::new()?;
    let resolver = Resolver::spawn(&credentials).await?;
    let proxy = super::super::HttpsProxy::spawn(&credentials).await?;
    let mut config = credentials.fetch_config();
    resolver.configure(&mut config, None)?;
    config.set_http_proxy(Some(proxy.url.clone()));
    config.set_http_no_proxy(Some(String::new()));
    let client = FetchClient::new(&config, new_shared_browser_cookie_store());
    let response = client
        .fetch(Request::get("http://origin.invalid/proxied")?)
        .await?;
    assert_eq!(response.body_text(), "through-https-proxy");
    assert!(client.shutdown().is_clean());
    let request = proxy.finish().await?;
    assert!(
        request
            .request_head
            .starts_with("GET http://origin.invalid/proxied HTTP/1.1\r\n")
    );
    assert!(resolver.queries.lock().is_empty());
    Ok(())
}
