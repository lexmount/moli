use std::{
    fs::OpenOptions,
    io::{Read, Write},
};

use anyhow::Context;
use foreign_types::ForeignTypeRef;
use openssl::{
    pkey::PKey,
    ssl::{NameType, Ssl, SslContext, SslContextBuilder, SslMethod},
    x509::X509,
};
use openssl_sys as ffi;

use super::*;
use crate::NetProfile;

const ORIGIN: &[u8] = b"\x03ech\x07invalid\0";

pub(super) fn https_answer<'a>(replies: &'a Replies, name: &str) -> Option<&'a [u8]> {
    match replies {
        Replies::HttpsRecord(data) if name.ends_with("._https.ech.invalid") => Some(data),
        Replies::HttpsAlias(_)
            if name.ends_with("._https.ech.invalid") || name.ends_with("._https.edge.invalid") =>
        {
            // HTTPS 0 edge.invalid.
            Some(b"\0\0\x04edge\x07invalid\0")
        }
        Replies::HttpsAlias(data) if name == "edge.invalid" => Some(data),
        _ => None,
    }
}

pub(super) fn record(config: &[u8], alpn: &[&str]) -> Replies {
    // At a non-default port the owner is _<port>._https.ech.invalid.
    // Specify the actual address target explicitly.
    Replies::HttpsRecord(service(ORIGIN, config, alpn))
}

fn service(target: &[u8], config: &[u8], alpn: &[&str]) -> Vec<u8> {
    let mut data = vec![0, 1];
    data.extend_from_slice(target);
    if !alpn.is_empty() {
        let mut protocols = Vec::new();
        for id in alpn {
            protocols.push(u8::try_from(id.len()).unwrap());
            protocols.extend_from_slice(id.as_bytes());
        }
        data.extend_from_slice(&1u16.to_be_bytes());
        data.extend_from_slice(&u16::try_from(protocols.len()).unwrap().to_be_bytes());
        data.extend_from_slice(&protocols);
    }
    let len = u16::try_from(config.len()).unwrap();
    data.extend_from_slice(&5u16.to_be_bytes());
    data.extend_from_slice(&(len + 2).to_be_bytes());
    data.extend_from_slice(&len.to_be_bytes());
    data.extend_from_slice(config);
    data
}

// The client learns the public configuration exclusively from the DoH response.
// AWS-LC exposes server-side ECH through its C API.
pub(super) fn server(credentials: &TlsCredentials) -> Result<(SslContext, Vec<u8>)> {
    make_server(credentials, "ech.invalid", true)
}

fn make_server(
    credentials: &TlsCredentials,
    host: &str,
    accept_ech: bool,
) -> Result<(SslContext, Vec<u8>)> {
    // Both local services share the trust store. Give each self-signed
    // certificate a distinct issuer as well as a distinct ECH key.
    let mut params = rcgen::CertificateParams::new(vec![host.to_owned(), "outer.test".to_owned()])?;
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, host);
    let key_pair = rcgen::KeyPair::generate()?;
    let identity = params.self_signed(&key_pair)?;
    let mut roots = OpenOptions::new()
        .append(true)
        .open(credentials.dir.join("ca.pem"))?;
    roots.write_all(identity.pem().as_bytes())?;
    let cert = X509::from_der(identity.der())?;
    let key = PKey::private_key_from_der(&key_pair.serialize_der())?;
    let mut ctx = SslContextBuilder::new(SslMethod::tls_server())?;
    ctx.set_certificate(&cert)?;
    ctx.set_private_key(&key)?;

    // SAFETY: all inputs outlive the calls. SSL_ECH_KEYS_add copies the
    // config and key, and SSL_CTX_set1_ech_keys retains the key set.
    let config = unsafe {
        let hpke = ffi::EVP_HPKE_KEY_new();
        assert!(!hpke.is_null());
        assert_eq!(
            ffi::EVP_HPKE_KEY_generate(hpke, ffi::EVP_hpke_x25519_hkdf_sha256()),
            1
        );
        let mut bytes = std::ptr::null_mut();
        let mut len = 0;
        assert_eq!(
            ffi::SSL_marshal_ech_config(&mut bytes, &mut len, 1, hpke, c"outer.test".as_ptr(), 32),
            1
        );
        let keys = ffi::SSL_ECH_KEYS_new();
        assert!(!keys.is_null());
        assert_eq!(ffi::SSL_ECH_KEYS_add(keys, 1, bytes, len, hpke), 1);
        if accept_ech {
            assert_eq!(ffi::SSL_CTX_set1_ech_keys(ctx.as_ptr(), keys), 1);
        }
        let config = std::slice::from_raw_parts(bytes, len).to_vec();
        ffi::OPENSSL_free(bytes.cast());
        ffi::SSL_ECH_KEYS_free(keys);
        ffi::EVP_HPKE_KEY_free(hpke);
        config
    };
    Ok((ctx.build(), config))
}

#[tokio::test]
async fn hard_ech_with_an_unsupported_version_sends_no_client_hello() -> Result<()> {
    let credentials = TlsCredentials::new()?;
    // Chromium ECHModeStrictUnusableConfig. Only change the version of
    // an otherwise usable config so invalid framing cannot mask the result.
    let (_, mut unsupported) = server(&credentials)?;
    unsupported[0] ^= 1;
    let err = assert_no_client_hello(&credentials, record(&unsupported, &[])).await?;
    assert!(
        format!("{err:#}").contains("no supported ECH configuration"),
        "{err:#}"
    );
    Ok(())
}

#[tokio::test]
async fn hard_ech_rejects_an_invalid_config_list_before_client_hello() -> Result<()> {
    let credentials = TlsCredentials::new()?;
    // Valid HTTPS service, but the list has only one byte of its length.
    let reply = Replies::HttpsRecord([&[0, 1], ORIGIN, &[0, 5, 0, 1, 0]].concat());
    let err = assert_no_client_hello(&credentials, reply).await?;
    assert!(
        err.downcast_ref::<curl::Error>()
            .is_some_and(curl::Error::is_ssl_connect_error),
        "{err:#}"
    );
    Ok(())
}

async fn assert_no_client_hello(
    credentials: &TlsCredentials,
    reply: Replies,
) -> Result<anyhow::Error> {
    assert_no_client_hello_with(credentials, reply, NetProfile::Default).await
}

async fn assert_no_client_hello_with(
    credentials: &TlsCredentials,
    reply: Replies,
    profile: NetProfile,
) -> Result<anyhow::Error> {
    let resolver = Resolver::with_replies(credentials, reply).await?;
    let mut config = credentials.fetch_config();
    config.set_net_profile(profile);
    resolver.configure(&mut config, Some(EchMode::Required))?;
    let client = FetchClient::new(&config, new_shared_browser_cookie_store());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let url = format!("https://ech.invalid:{port}/private");
    let err = client.fetch(Request::get(&url)?).await.unwrap_err();
    assert!(client.shutdown().is_clean());
    let (mut socket, _) = timeout(Duration::from_secs(3), listener.accept()).await??;
    let mut byte = [0];
    assert_eq!(
        timeout(Duration::from_secs(3), socket.read(&mut byte)).await??,
        0
    );
    Ok(err)
}

#[tokio::test]
async fn hard_ech_rejection_does_not_send_an_http_request_or_retry_in_clear() -> Result<()> {
    let credentials = TlsCredentials::new()?;
    // Advertise a usable config but withhold its key from the TLS server.
    // The certificate is valid for both the public and private names.
    let (context, config) = make_server(&credentials, "ech.invalid", false)?;
    assert_rejected(&credentials, context, &config).await
}

#[tokio::test]
async fn hard_ech_rejects_stale_keys_after_rotation() -> Result<()> {
    // Chromium ECHWrongKeys. The server still supports ECH and has the
    // same public name and config ID, but the client has the previous key.
    let credentials = TlsCredentials::new()?;
    let (_, previous) = server(&credentials)?;
    let (context, current) = server(&credentials)?;
    assert_ne!(previous, current);
    assert_rejected(&credentials, context, &previous).await
}

async fn assert_rejected(
    credentials: &TlsCredentials,
    context: SslContext,
    advertised: &[u8],
) -> Result<()> {
    let resolver = Resolver::with_replies(credentials, record(advertised, &[])).await?;
    let mut config = credentials.fetch_config();
    resolver.configure(&mut config, Some(EchMode::Required))?;
    let client = FetchClient::new(&config, new_shared_browser_cookie_store());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let url = format!("https://ech.invalid:{port}/private");
    let origin = async {
        let socket = listener.accept().await?.0.into_std()?;
        tokio::task::spawn_blocking(move || {
            socket.set_nonblocking(false)?;
            socket.set_read_timeout(Some(Duration::from_secs(3)))?;
            socket.set_write_timeout(Some(Duration::from_secs(3)))?;
            let mut stream = openssl::ssl::SslStream::new(Ssl::new(&context)?, socket)?;
            if stream.accept().is_ok() {
                assert!(
                    !matches!(stream.read(&mut [0]), Ok(1)),
                    "unexpected application data"
                );
            }
            assert_eq!(
                stream.ssl().servername(NameType::HOST_NAME),
                Some("outer.test")
            );
            Ok::<_, anyhow::Error>(())
        })
        .await?
    };
    let request = Request::get(&url)?;
    let (served, fetched) = timeout(Duration::from_secs(8), async {
        tokio::join!(origin, client.fetch(request))
    })
    .await?;
    served?;
    let err = fetched.unwrap_err();
    // curl-sys does not expose libcurl's dedicated ECH rejection code.
    const CURLE_ECH_REQUIRED: curl_sys::CURLcode = 101;
    assert_eq!(
        err.downcast_ref::<curl::Error>().map(curl::Error::code),
        Some(CURLE_ECH_REQUIRED),
        "{err:#}"
    );
    assert!(client.shutdown().is_clean());
    assert_eq!(
        listener.into_std()?.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    Ok(())
}

#[tokio::test]
async fn hard_ech_completes_an_accepted_handshake_and_http_request() -> Result<()> {
    verify_handshake(EchMode::Required, &[], true).await
}

#[tokio::test]
async fn opportunistic_ech_distinguishes_usable_and_unsupported_versions() -> Result<()> {
    for supported in [true, false] {
        verify_handshake(EchMode::Opportunistic, &[], supported).await?;
    }
    Ok(())
}

#[tokio::test]
async fn hard_ech_preserves_default_protocols_with_advertised_alpn() -> Result<()> {
    // Firefox test_httpssvc_ech_with_alpn.js. Without no-default-alpn,
    // other protocol IDs in the HTTPS RR do not exclude the default ALPN.
    for alpn in [
        &["http/1.1"][..],
        &["h2"],
        &["h3"],
        &["http/1.1", "h2"],
        &["h3", "h2"],
        &["unknown"],
    ] {
        verify_handshake(EchMode::Required, alpn, true)
            .await
            .with_context(|| format!("HTTPS RR alpn={alpn:?}"))?;
    }
    Ok(())
}

async fn verify_handshake(mode: EchMode, alpn: &[&str], supported: bool) -> Result<()> {
    verify_handshake_with(mode, alpn, supported, NetProfile::Default).await
}

async fn verify_handshake_with(
    mode: EchMode,
    alpn: &[&str],
    supported: bool,
    profile: NetProfile,
) -> Result<()> {
    let credentials = TlsCredentials::new()?;
    let (context, mut ech_config) = server(&credentials)?;
    if !supported {
        ech_config[0] ^= 1;
    }
    let resolver = Resolver::with_replies(&credentials, record(&ech_config, alpn)).await?;
    let mut config = credentials.fetch_config();
    config.set_net_profile(profile);
    resolver.configure(&mut config, Some(mode))?;
    let client = FetchClient::new(&config, new_shared_browser_cookie_store());
    fetch_from_tls(&client, "ech.invalid", context, supported).await?;
    assert!(client.shutdown().is_clean());
    Ok(())
}

#[tokio::test]
async fn https_alias_keys_are_used_only_by_the_addressed_service() -> Result<()> {
    let credentials = TlsCredentials::new()?;
    let (origin, origin_config) = server(&credentials)?;
    let (edge, edge_config) = make_server(&credentials, "edge.invalid", true)?;
    assert_ne!(origin_config, edge_config);
    // Both names point at HTTPS 1 . ech=... owned by edge.invalid. Only
    // the edge has its key. The origin still serves its own A/AAAA result.
    let resolver = Resolver::with_replies(
        &credentials,
        Replies::HttpsAlias(service(b"\0", &edge_config, &[])),
    )
    .await?;
    let mut config = credentials.fetch_config();
    resolver.configure(&mut config, Some(EchMode::Opportunistic))?;
    let client = FetchClient::new(&config, new_shared_browser_cookie_store());
    fetch_from_tls(&client, "ech.invalid", origin, false).await?;
    assert!(client.shutdown().is_clean());
    let queries = resolver.queries.lock().clone();
    assert_eq!(queries.len(), 4);
    assert_eq!(queries[0], ("ech.invalid".into(), 1));
    assert_eq!(queries[1], ("ech.invalid".into(), 28));
    assert_eq!(queries[2].1, 65);
    assert_eq!(queries[3], ("edge.invalid".into(), 65));

    resolver.configure(&mut config, Some(EchMode::Required))?;
    let client = FetchClient::new(&config, new_shared_browser_cookie_store());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!(
        "https://ech.invalid:{}/private",
        listener.local_addr()?.port()
    );
    let err = client.fetch(Request::get(&url)?).await.unwrap_err();
    assert!(
        format!("{err:#}").contains("no ECH configuration"),
        "{err:#}"
    );
    assert_eq!(
        listener.into_std()?.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    fetch_from_tls(&client, "edge.invalid", edge, true).await?;
    assert!(client.shutdown().is_clean());
    Ok(())
}

// `--net-profile chrome` turns on ECH GREASE at SSL_CB_HANDSHAKE_START. AWS-LC
// selects a real ECH config after that callback and sends GREASE only when none
// was selected (ssl_encrypt_client_hello), so real ECH must win, and hard mode
// must still refuse to send a GREASE-only ClientHello.
#[tokio::test]
async fn chrome_profile_hard_ech_completes_an_accepted_handshake() -> Result<()> {
    verify_handshake_with(EchMode::Required, &[], true, NetProfile::Chrome).await
}

#[tokio::test]
async fn chrome_profile_opportunistic_ech_uses_real_ech_or_falls_back() -> Result<()> {
    for supported in [true, false] {
        verify_handshake_with(EchMode::Opportunistic, &[], supported, NetProfile::Chrome)
            .await
            .with_context(|| format!("supported={supported}"))?;
    }
    Ok(())
}

#[tokio::test]
async fn chrome_profile_hard_ech_does_not_send_a_grease_client_hello() -> Result<()> {
    let credentials = TlsCredentials::new()?;
    let (_, mut unsupported) = server(&credentials)?;
    unsupported[0] ^= 1;
    let err =
        assert_no_client_hello_with(&credentials, record(&unsupported, &[]), NetProfile::Chrome)
            .await?;
    assert!(
        format!("{err:#}").contains("no supported ECH configuration"),
        "{err:#}"
    );
    Ok(())
}

async fn fetch_from_tls(
    client: &FetchClient,
    host: &'static str,
    context: SslContext,
    expect_ech: bool,
) -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let url = format!("https://{host}:{port}/private");

    let origin = async {
        let socket = listener.accept().await?.0.into_std()?;
        tokio::task::spawn_blocking(move || {
            socket.set_nonblocking(false)?;
            socket.set_read_timeout(Some(Duration::from_secs(5)))?;
            socket.set_write_timeout(Some(Duration::from_secs(5)))?;
            let mut stream = Ssl::new(&context)?.accept(socket)?;
            // SAFETY: the connected stream owns this SSL for the entire call.
            assert_eq!(
                unsafe { ffi::SSL_ech_accepted(stream.ssl().as_ptr()) },
                i32::from(expect_ech)
            );
            assert_eq!(stream.ssl().servername(NameType::HOST_NAME), Some(host));
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte)?;
                head.push(byte[0]);
            }
            assert!(head.starts_with(b"GET /private HTTP/1.1\r\n"));
            stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
            )?;
            Ok::<_, anyhow::Error>(())
        })
        .await?
    };
    let fetch = Transport::Raw.fetch(client, Request::get(&url)?);
    let (served, fetched) = timeout(Duration::from_secs(8), async {
        tokio::join!(origin, fetch)
    })
    .await?;
    fetched.with_context(|| format!("fetch from {host}, server result {served:?}"))?;
    served?;
    Ok(())
}
