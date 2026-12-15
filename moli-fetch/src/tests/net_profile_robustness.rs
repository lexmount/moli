//! Chrome network profile against unusual local servers: every case ends in
//! a response or a clean libcurl error, never a hang or a crash.

use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        self, CertificateCompressionAlgorithm, ServerConfig,
        compress::{CertCompressor, CompressionFailed, CompressionLevel},
        pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
    },
};

use super::net_profile::{DEADLINE, chrome_config, navigation, record_one};
use super::*;

/// Counts brotli compressions, i.e. handshakes that sent a compressed chain.
static BROTLI_COMPRESSIONS: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug)]
struct Brotli;

impl CertCompressor for Brotli {
    fn compress(
        &self,
        input: Vec<u8>,
        _level: CompressionLevel,
    ) -> Result<Vec<u8>, CompressionFailed> {
        let mut output = vec![0; input.len() + 1024];
        let mut written = output.len();
        // SAFETY: both buffers are valid for the lengths passed.
        let ok = unsafe {
            brotlic_sys::BrotliEncoderCompress(
                brotlic_sys::BROTLI_DEFAULT_QUALITY.into(),
                brotlic_sys::BROTLI_DEFAULT_WINDOW.into(),
                brotlic_sys::BrotliEncoderMode_BROTLI_MODE_GENERIC,
                input.len(),
                input.as_ptr(),
                &mut written,
                output.as_mut_ptr(),
            )
        };
        if ok == 0 {
            return Err(CompressionFailed);
        }
        output.truncate(written);
        BROTLI_COMPRESSIONS.fetch_add(1, Ordering::SeqCst);
        Ok(output)
    }

    fn algorithm(&self) -> CertificateCompressionAlgorithm {
        CertificateCompressionAlgorithm::Brotli
    }
}

fn acceptor(alpn: &[&[u8]], tls12_only: bool, brotli: bool) -> Result<TlsAcceptor> {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()])?;
    let builder = if tls12_only {
        ServerConfig::builder_with_protocol_versions(&[&rustls::version::TLS12])
    } else {
        ServerConfig::builder()
    };
    let mut config = builder.with_no_client_auth().with_single_cert(
        vec![CertificateDer::from(cert.cert.der().to_vec())],
        PrivateKeyDer::from(PrivatePkcs8KeyDer::from(cert.key_pair.serialize_der())),
    )?;
    config.alpn_protocols = alpn.iter().map(|protocol| protocol.to_vec()).collect();
    if brotli {
        config.cert_compressors = vec![&Brotli];
    }
    Ok(TlsAcceptor::from(Arc::new(config)))
}

#[derive(Clone, Copy)]
enum H2Behaviour {
    Answer,
    LargeResponseHeaders,
    GoawayMidBody,
    ResetAfterHeaders,
    Delayed,
}

/// h2 (or, without h2 ALPN, HTTP/1.1) server answering with `behaviour`.
async fn serve(
    acceptor: TlsAcceptor,
    behaviour: H2Behaviour,
) -> Result<(String, Arc<AtomicUsize>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("https://localhost:{}/", listener.local_addr()?.port());
    let connections = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&connections);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            counter.fetch_add(1, Ordering::SeqCst);
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(stream).await else {
                    return;
                };
                if tls.get_ref().1.alpn_protocol() != Some(b"h2") {
                    let mut head = Vec::new();
                    let mut byte = [0];
                    while !head.ends_with(b"\r\n\r\n") {
                        if tls.read_exact(&mut byte).await.is_err() {
                            return;
                        }
                        head.push(byte[0]);
                    }
                    let _ = tls
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                        )
                        .await;
                    let _ = tls.shutdown().await;
                    return;
                }
                let Ok(mut connection) = ::h2::server::handshake(tls).await else {
                    return;
                };
                while let Some(Ok((_, mut respond))) = connection.accept().await {
                    let mut response = http::Response::builder().status(200);
                    if let H2Behaviour::LargeResponseHeaders = behaviour {
                        for index in 0..64 {
                            response =
                                response.header(format!("x-large-{index}"), "v".repeat(1000));
                        }
                    }
                    let Ok(response) = response.body(()) else {
                        return;
                    };
                    let Ok(mut body) = respond.send_response(response, false) else {
                        return;
                    };
                    match behaviour {
                        H2Behaviour::Answer | H2Behaviour::LargeResponseHeaders => {
                            let _ = body.send_data("ok".into(), true);
                        }
                        H2Behaviour::Delayed => {
                            tokio::spawn(async move {
                                tokio::time::sleep(Duration::from_millis(50)).await;
                                let _ = body.send_data("ok".into(), true);
                            });
                        }
                        H2Behaviour::ResetAfterHeaders => {
                            body.send_reset(::h2::Reason::INTERNAL_ERROR)
                        }
                        H2Behaviour::GoawayMidBody => {
                            let _ = body.send_data("partial".into(), false);
                            connection.abrupt_shutdown(::h2::Reason::INTERNAL_ERROR);
                            // Drive the GOAWAY out, then close the connection.
                            while let Some(Ok(_)) = connection.accept().await {}
                            return;
                        }
                    }
                }
            });
        }
    });
    Ok((url, connections))
}

async fn fetch(config: FetchConfig, url: &str) -> Result<Response> {
    let client = FetchClient::new(&config, new_shared_browser_cookie_store());
    tokio::time::timeout(DEADLINE, client.fetch(navigation(url)?))
        .await
        .context("fetch hung")?
}

/// A failed fetch must carry libcurl's error `code` (as `[N]`).
fn assert_curl_error(result: Result<Response>, case: &str, code: &str) {
    let error = format!(
        "{:#}",
        result
            .err()
            .unwrap_or_else(|| panic!("{case}: expected an error"))
    );
    assert!(
        error.contains(code),
        "{case}: expected {code}, got `{error}`"
    );
    eprintln!("{case}: {error}");
}

#[tokio::test]
async fn chrome_profile_survives_servers_without_alpn_or_tls13() -> Result<()> {
    let record = record_one(chrome_config(), navigation, &[]).await?;
    assert_eq!(record.alpn, None);
    for alpn in [&[b"h2".as_slice()][..], &[b"http/1.1".as_slice()][..]] {
        let (url, _) = serve(acceptor(alpn, true, false)?, H2Behaviour::Answer).await?;
        let response = fetch(chrome_config(), &url).await?;
        assert_eq!(response.status, 200);
        assert_eq!(response.body_text(), "ok");
    }
    Ok(())
}

#[tokio::test]
async fn chrome_profile_accepts_a_brotli_compressed_certificate() -> Result<()> {
    let (url, _) = serve(acceptor(&[b"h2"], false, true)?, H2Behaviour::Answer).await?;
    let response = fetch(chrome_config(), &url).await?;
    assert_eq!(response.status, 200);
    assert!(
        BROTLI_COMPRESSIONS.load(Ordering::SeqCst) > 0,
        "chain was not compressed"
    );
    Ok(())
}

#[tokio::test]
async fn chrome_profile_handles_large_response_headers() -> Result<()> {
    // 64 KB spread over CONTINUATION frames, within the profile's
    // SETTINGS_MAX_HEADER_LIST_SIZE of 256 KiB.
    let (url, _) = serve(
        acceptor(&[b"h2"], false, false)?,
        H2Behaviour::LargeResponseHeaders,
    )
    .await?;
    let response = fetch(chrome_config(), &url).await?;
    assert_eq!(response.status, 200);
    assert_eq!(response.body_text(), "ok");
    Ok(())
}

/// GOAWAY in the middle of a GET body: Moli retries the safe request once
/// over HTTP/1.1 (still with the profile). RST_STREAM is terminal.
#[tokio::test]
async fn chrome_profile_recovers_from_goaway_and_reports_reset() -> Result<()> {
    let both: &[&[u8]] = &[b"h2", b"http/1.1"];
    let (url, connections) =
        serve(acceptor(both, false, false)?, H2Behaviour::GoawayMidBody).await?;
    let response = fetch(chrome_config(), &url).await?;
    assert_eq!(response.body_text(), "ok");
    assert_eq!(connections.load(Ordering::SeqCst), 2, "one HTTP/1.1 retry");
    let (url, _) = serve(
        acceptor(both, false, false)?,
        H2Behaviour::ResetAfterHeaders,
    )
    .await?;
    assert_curl_error(fetch(chrome_config(), &url).await, "RST_STREAM", "[92]");
    Ok(())
}

#[tokio::test]
async fn chrome_profile_times_out_on_a_silent_server() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("https://localhost:{}/", listener.local_addr()?.port());
    let _held = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            held.push(stream);
        }
    });
    let mut config = chrome_config();
    config.set_request_timeout_ms(1_000);
    assert_curl_error(fetch(config, &url).await, "silent server", "[28]");
    Ok(())
}

#[tokio::test]
async fn chrome_profile_completes_thirty_concurrent_streams() -> Result<()> {
    let (url, connections) = serve(acceptor(&[b"h2"], false, false)?, H2Behaviour::Delayed).await?;
    let client = FetchClient::new(&chrome_config(), new_shared_browser_cookie_store());
    let mut requests = tokio::task::JoinSet::new();
    for index in 0..30 {
        let client = client.clone();
        let request = subresource_request(&format!("{url}r{index}"))?;
        requests.spawn(async move { client.fetch(request).await });
    }
    let mut completed = 0;
    while let Some(result) = tokio::time::timeout(DEADLINE, requests.join_next()).await? {
        assert_eq!(result??.status, 200);
        completed += 1;
    }
    assert_eq!(completed, 30);
    eprintln!(
        "30 streams over {} connection(s)",
        connections.load(Ordering::SeqCst)
    );
    assert!(connections.load(Ordering::SeqCst) >= 1);
    Ok(())
}

fn subresource_request(url: &str) -> Result<Request> {
    super::net_profile::subresource(BrowserRequestMetadata::Image)(url)
}
