use std::sync::Arc;

use anyhow::{Result, ensure};
use moli_cookie_jar::new_shared_browser_cookie_store;
use parking_lot::Mutex;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Notify,
    task::{JoinHandle, JoinSet},
    time::{Duration, timeout},
};
use tokio_rustls::TlsAcceptor;
use url::Url;

use super::{TlsCredentials, TlsServer, Transport};
use crate::tests::support::{ScriptedHttpServer, ScriptedResponse};
use crate::{DnsOverHttps, EchMode, FetchClient, FetchConfig, Request};

#[cfg(unix)]
mod ech;
mod transport;

enum Replies {
    Normal,
    #[cfg(unix)]
    HttpsRecord(Vec<u8>),
    #[cfg(unix)]
    HttpsAlias(Vec<u8>),
    AddressHeaders(String),
    Chunked,
    AddIpv6OnSecondLookup,
    PauseAddress {
        started: Arc<Notify>,
        resume: Arc<Notify>,
    },
}

struct Resolver {
    port: u16,
    queries: Arc<Mutex<Vec<(String, u16)>>>,
    task: JoinHandle<()>,
}

impl Drop for Resolver {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Resolver {
    async fn spawn(credentials: &TlsCredentials) -> Result<Self> {
        Self::with_replies(credentials, Replies::Normal).await
    }

    async fn with_replies(credentials: &TlsCredentials, replies: Replies) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let acceptor = credentials.acceptor.clone();
        let replies = Arc::new(replies);
        let queries = Arc::new(Mutex::new(Vec::new()));
        let observed = queries.clone();
        let task = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            while let Ok((socket, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                let observed = observed.clone();
                let replies = replies.clone();
                connections
                    .spawn(async move { answer(acceptor, socket, &observed, &replies).await });
            }
        });
        Ok(Self {
            port,
            queries,
            task,
        })
    }

    fn configure(&self, config: &mut FetchConfig, mode: Option<EchMode>) -> Result<()> {
        let url = Url::parse(&format!("https://resolver.invalid:{}/dns-query", self.port))?;
        config.set_http_host_resolve(vec![format!("resolver.invalid:{}:127.0.0.1", self.port)])?;
        config.set_dns_over_https(Some(DnsOverHttps::new(url, mode)?));
        Ok(())
    }
}

// Moli issues one RFC 8484 POST per question. The resolver also serves
// a regular page to exercise cold transfers to its own host and port.
async fn answer(
    acceptor: TlsAcceptor,
    socket: TcpStream,
    observed: &Mutex<Vec<(String, u16)>>,
    replies: &Replies,
) -> Result<()> {
    let mut stream = acceptor.accept(socket).await?;
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await?);
    }
    let head = String::from_utf8(head)?.to_ascii_lowercase();
    if head.starts_with("get /page http/1.1\r\n") {
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .await?;
        stream.flush().await?;
        return Ok(());
    }
    ensure!(
        stream
            .get_ref()
            .1
            .peer_certificates()
            .unwrap_or_default()
            .is_empty()
    );
    ensure!(head.starts_with("post /dns-query http/1.1\r\n"));
    ensure!(head.contains("content-type: application/dns-message"));
    ensure!(head.contains("accept: application/dns-message"));
    ensure!(!head.contains("x-moli-origin-only:"));
    ensure!(!head.contains("\r\ncookie:"));
    let len = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "))
        .unwrap();
    let mut packet = vec![0; len.parse()?];
    stream.read_exact(&mut packet).await?;
    let mut labels = Vec::new();
    let mut cursor = 12;
    while packet[cursor] != 0 {
        let end = cursor + 1 + usize::from(packet[cursor]);
        labels.push(std::str::from_utf8(&packet[cursor + 1..end])?);
        cursor = end;
    }
    let name = labels.join(".");
    let qtype = u16::from_be_bytes([packet[cursor + 1], packet[cursor + 2]]);
    let repeated = {
        let mut queries = observed.lock();
        let key = (name.clone(), qtype);
        let repeated = queries.contains(&key);
        queries.push(key);
        repeated
    };
    let mut headers = "200 OK\r\nContent-Type: application/dns-message";
    packet.truncate(cursor + 5);
    packet[2..4].copy_from_slice(&[0x81, 0x80]);
    packet[6..12].fill(0);
    if qtype == 1
        && matches!(
            name.as_str(),
            "origin.invalid" | "ech.invalid" | "edge.invalid" | "mixed.invalid" | "localhost"
        )
    {
        match replies {
            Replies::AddressHeaders(custom) => headers = custom,
            Replies::PauseAddress { started, resume } if !repeated => {
                started.notify_one();
                resume.notified().await;
            }
            _ => {}
        }
        packet[7] = 1;
        packet.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 30, 0, 4, 127, 0, 0, 1]);
    } else if qtype == 28
        && (name == "mixed.invalid"
            || (matches!(replies, Replies::AddIpv6OnSecondLookup) && repeated))
    {
        packet[7] = 1;
        packet.extend_from_slice(&[0xc0, 12, 0, 28, 0, 1, 0, 0, 0, 30, 0, 16]);
        packet.extend_from_slice(&std::net::Ipv6Addr::LOCALHOST.octets());
    } else if qtype == 28 && name == "localhost" {
        packet[3] = 0x82; // SERVFAIL after a usable IPv4 answer.
    } else if qtype == 28 && !matches!(replies, Replies::AddIpv6OnSecondLookup) {
        // A cacheable NODATA response. The SOA has a 30s TTL and MINIMUM.
        packet[9] = 1;
        packet.extend_from_slice(&[0xc0, 12, 0, 6, 0, 1, 0, 0, 0, 30, 0, 22, 0, 0]);
        packet.extend_from_slice(&[0; 16]);
        packet.extend_from_slice(&30u32.to_be_bytes());
    }
    #[cfg(unix)]
    if qtype == 65
        && let Some(rdata) = ech::https_answer(replies, &name)
    {
        packet[7] = 1;
        packet.extend_from_slice(&[0xc0, 12, 0, 65, 0, 1, 0, 0, 0, 30]);
        packet.extend_from_slice(&u16::try_from(rdata.len())?.to_be_bytes());
        packet.extend_from_slice(rdata);
    }
    if matches!(replies, Replies::Chunked) {
        let head = format!(
            "HTTP/1.1 {headers}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(head.as_bytes()).await?;
        for chunk in packet.chunks(7) {
            stream
                .write_all(format!("{:x}\r\n", chunk.len()).as_bytes())
                .await?;
            stream.write_all(chunk).await?;
            stream.write_all(b"\r\n").await?;
        }
        stream.write_all(b"0\r\n\r\n").await?;
        stream.flush().await?;
        return Ok(());
    }
    let head = format!(
        "HTTP/1.1 {headers}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        packet.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(&packet).await?;
    stream.flush().await?;
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn cold_connection_to_the_resolver_does_not_block_its_own_https_query() -> Result<()> {
    for limited in [false, true] {
        let credentials = TlsCredentials::new()?;
        let resolver = Resolver::spawn(&credentials).await?;
        let mut config = credentials.fetch_config();
        resolver.configure(&mut config, None)?;
        if limited {
            config.set_transport_connection_limits(Some(1), Some(1), None);
        }
        let client = FetchClient::new(&config, new_shared_browser_cookie_store());
        let url = format!("https://resolver.invalid:{}/page", resolver.port);
        Transport::Raw.fetch(&client, Request::get(&url)?).await?;
        assert!(client.shutdown().is_clean());
        // The address is pinned, but opportunistic ECH still needs HTTPS RR.
        assert_eq!(
            *resolver.queries.lock(),
            [(format!("_{}._https.resolver.invalid", resolver.port), 65)]
        );
    }
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn doh_https_record_changes_the_outer_name_for_https_and_wss() -> Result<()> {
    use moli_curl::{
        ProxyRoute,
        websocket::{CurlWebSocketEvent, CurlWebSocketRequest},
    };
    use tokio_rustls::{LazyConfigAcceptor, rustls::server::Acceptor};

    let credentials = TlsCredentials::new()?;
    let (_, ech_config) = ech::server(&credentials)?;
    let resolver = Resolver::with_replies(&credentials, ech::record(&ech_config, &[])).await?;
    let mut config = credentials.fetch_config();
    resolver.configure(&mut config, Some(EchMode::Required))?;
    let client = FetchClient::new(&config, new_shared_browser_cookie_store());
    for scheme in ["https", "wss"] {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let url = format!("{scheme}://ech.invalid:{port}/");
        let capture = async {
            let (socket, _) = listener.accept().await?;
            let hello = LazyConfigAcceptor::new(Acceptor::default(), socket)
                .await
                .map_err(|error| {
                    anyhow::anyhow!("{scheme}: {error}, questions {:?}", resolver.queries.lock())
                })?;
            assert_eq!(hello.client_hello().server_name(), Some("outer.test"));
            // End the handshake here. The client must report a failed transfer.
            Ok::<_, anyhow::Error>(())
        };
        let connect = async {
            if scheme == "https" {
                let error = client.fetch(Request::get(&url)?).await.unwrap_err();
                assert!(
                    error
                        .downcast_ref::<curl::Error>()
                        .is_some_and(curl::Error::is_ssl_connect_error),
                    "{error:#}"
                );
            } else {
                let mut request = CurlWebSocketRequest::new(url);
                request.tls = config.tls_config().clone();
                let mut connection = client.handle().websocket_connector().connect_on_route(
                    request,
                    &ProxyRoute::Direct,
                    &[],
                )?;
                assert!(matches!(
                    connection.recv().await,
                    Some(CurlWebSocketEvent::Handshake { result: Err(_), .. })
                ));
            }
            Ok::<_, anyhow::Error>(())
        };
        timeout(Duration::from_secs(8), async {
            let (received, connected) = tokio::join!(capture, connect);
            connected.and(received)
        })
        .await??;
        let name = format!("_{port}._https.ech.invalid");
        assert!(resolver.queries.lock().contains(&(name, 65)));
    }
    assert!(client.shutdown().is_clean());
    Ok(())
}

#[tokio::test]
async fn doh_bootstraps_only_the_resolver_and_connects_to_the_named_origin() -> Result<()> {
    let credentials = TlsCredentials::new()?;
    let resolver = Resolver::spawn(&credentials).await?;
    let server = TlsServer::spawn(&credentials).await?;
    let mut url = server.url.clone();
    url.set_host(Some("origin.invalid"))?;
    let mut config = credentials.fetch_config();
    resolver.configure(&mut config, None)?;
    for transport in Transport::ALL {
        let client = FetchClient::new(&config, new_shared_browser_cookie_store());
        transport
            .fetch(&client, Request::get(url.as_str())?)
            .await?;
        assert!(client.shutdown().is_clean());
    }
    assert_eq!(server.requests.lock().len(), Transport::ALL.len());
    assert_eq!(
        resolver
            .queries
            .lock()
            .iter()
            .filter(|(name, ty)| name == "origin.invalid" && *ty == 1)
            .count(),
        Transport::ALL.len(),
        "each client must use a separate DNS partition"
    );
    Ok(())
}

#[tokio::test]
async fn doh_checks_the_entire_cached_answer_for_http_and_websocket() -> Result<()> {
    use moli_curl::websocket::{CurlWebSocketEvent, CurlWebSocketRequest};

    let credentials = TlsCredentials::new()?;
    let resolver = Resolver::spawn(&credentials).await?;
    let mut config = credentials.fetch_config();
    resolver.configure(&mut config, None)?;
    // The resolver and the destination IPv4 address are allowed. Only the
    // second family in the answer is blocked.
    config.set_network_blocking(false, vec!["::1/128".parse()?]);
    let client = FetchClient::new(&config, new_shared_browser_cookie_store());
    let server = ScriptedHttpServer::spawn(vec![ScriptedResponse::ok("ok")]);
    let mut url = Url::parse(&server.url())?;
    url.set_host(Some("mixed.invalid"))?;
    for transport in Transport::ALL {
        let err = transport
            .fetch(&client, Request::get(url.as_str())?)
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("blocked address `::1`"),
            "{err:#}"
        );
    }
    url.set_scheme("ws").unwrap();
    let mut request = CurlWebSocketRequest::new(url.to_string());
    request.tls = config.tls_config().clone();
    let mut connection = client.handle().websocket_connector().connect(request)?;
    let event = connection.recv().await;
    assert!(
        matches!(&event, Some(CurlWebSocketEvent::Closed {result: Err(err)})
        if err.contains("blocked address `::1`")),
        "{event:?}"
    );
    assert!(client.shutdown().is_clean());
    assert_eq!(
        *resolver.queries.lock(),
        [("mixed.invalid".into(), 1), ("mixed.invalid".into(), 28)]
    );
    assert_eq!(server.hits(), 0);
    server.shutdown();
    Ok(())
}

#[tokio::test]
async fn doh_does_not_fall_back_to_system_dns_or_partial_answers() -> Result<()> {
    let credentials = TlsCredentials::new()?;
    let resolver = Resolver::spawn(&credentials).await?;
    let mut config = credentials.fetch_config();
    resolver.configure(&mut config, None)?;
    let client = FetchClient::new(&config, new_shared_browser_cookie_store());
    let server = ScriptedHttpServer::spawn(vec![ScriptedResponse::ok("ok")]);
    let mut url = Url::parse(&server.url())?;
    // Both the A answer and system DNS for localhost would reach our server.
    url.set_host(Some("localhost"))?;
    for _ in 0..2 {
        let err = client.fetch(Request::get(url.as_str())?).await.unwrap_err();
        assert!(format!("{err:#}").contains("DoH AAAA"), "{err:#}");
    }
    assert!(client.shutdown().is_clean());
    assert_eq!(
        resolver.queries.lock().len(),
        4,
        "failed answers must not be cached"
    );
    assert_eq!(server.hits(), 0);
    server.shutdown();
    Ok(())
}

#[tokio::test]
async fn doh_private_network_policy_applies_to_the_resolver_itself() -> Result<()> {
    let credentials = TlsCredentials::new()?;
    let resolver = Resolver::spawn(&credentials).await?;
    for pinned in [false, true] {
        let mut config = credentials.fetch_config();
        config.set_network_blocking(true, vec![]);
        if pinned {
            resolver.configure(&mut config, None)?;
        } else {
            let url = Url::parse(&format!("https://127.0.0.1:{}/dns-query", resolver.port))?;
            config.set_dns_over_https(Some(DnsOverHttps::new(url, None)?));
        }
        let client = FetchClient::new(&config, new_shared_browser_cookie_store());
        let err = client
            .fetch(Request::get("http://origin.invalid/")?)
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("blocked private network address `127.0.0.1`"),
            "{err:#}"
        );
        assert!(client.shutdown().is_clean());
    }
    assert!(resolver.queries.lock().is_empty());
    Ok(())
}

#[tokio::test]
async fn doh_requires_trusted_resolver_tls_even_for_an_http_origin() -> Result<()> {
    let credentials = TlsCredentials::new()?;
    let resolver = Resolver::spawn(&credentials).await?;
    let server = ScriptedHttpServer::spawn(vec![ScriptedResponse::ok("ok")]);
    let mut url = Url::parse(&server.url())?;
    url.set_host(Some("origin.invalid"))?;
    let mut config = FetchConfig::default();
    config.set_http_proxy(Some(String::new()));
    config.set_request_timeout_ms(5_000);
    config.set_tls_verify_host(false);
    resolver.configure(&mut config, None)?;

    let client = FetchClient::new(&config, new_shared_browser_cookie_store());
    let error = client.fetch(Request::get(url.as_str())?).await.unwrap_err();
    assert!(
        error
            .downcast_ref::<curl::Error>()
            .is_some_and(curl::Error::is_couldnt_resolve_host),
        "{error:#}"
    );
    assert!(client.shutdown().is_clean());
    assert!(resolver.queries.lock().is_empty());
    assert_eq!(server.hits(), 0);

    config.set_tls_credentials(Some(credentials.dir.join("ca.pem")), None, None, None);
    let client = FetchClient::new(&config, new_shared_browser_cookie_store());
    Transport::Raw
        .fetch(&client, Request::get(url.as_str())?)
        .await?;
    assert!(client.shutdown().is_clean());
    assert_eq!(server.hits(), 1);
    server.shutdown();
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn hard_ech_queries_the_https_record_and_fails_without_a_config() -> Result<()> {
    let credentials = TlsCredentials::new()?;
    let resolver = Resolver::spawn(&credentials).await?;
    let server = TlsServer::spawn(&credentials).await?;
    let mut url = server.url.clone();
    url.set_host(Some("origin.invalid"))?;
    let mut config = credentials.fetch_config();
    resolver.configure(&mut config, Some(EchMode::Required))?;
    let client = FetchClient::new(&config, new_shared_browser_cookie_store());
    let error = Transport::Buffered
        .fetch(&client, Request::get(url.as_str())?)
        .await
        .unwrap_err();
    assert!(
        error
            .downcast_ref::<curl::Error>()
            .is_some_and(curl::Error::is_ssl_connect_error),
        "{error:#}"
    );
    assert!(client.shutdown().is_clean());
    assert!(server.requests.lock().is_empty());
    let name = format!("_{}._https.origin.invalid", url.port().unwrap());
    assert!(resolver.queries.lock().contains(&(name, 65)));
    Ok(())
}
