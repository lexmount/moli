use std::{
    fs::OpenOptions,
    io::{Read, Write},
    time::Duration,
};

use foreign_types::ForeignTypeRef;
use openssl::{
    pkey::PKey,
    ssl::{NameType, Ssl, SslContext, SslContextBuilder, SslMethod},
    x509::X509,
};
use openssl_sys as ffi;

use super::*;

// The client learns the public configuration exclusively from the DoH response.
// AWS-LC exposes server-side ECH through its C API.
pub(super) fn server(credentials: &TlsCredentials) -> Result<(SslContext, Vec<u8>)> {
    let identity = rcgen::generate_simple_self_signed(["ech.invalid".into(), "outer.test".into()])?;
    let mut roots = OpenOptions::new()
        .append(true)
        .open(credentials.dir.join("ca.pem"))?;
    roots.write_all(identity.cert.pem().as_bytes())?;
    let cert = X509::from_der(identity.cert.der())?;
    let key = PKey::private_key_from_der(&identity.key_pair.serialize_der())?;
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
        assert_eq!(ffi::SSL_CTX_set1_ech_keys(ctx.as_ptr(), keys), 1);
        let config = std::slice::from_raw_parts(bytes, len).to_vec();
        ffi::OPENSSL_free(bytes.cast());
        ffi::SSL_ECH_KEYS_free(keys);
        ffi::EVP_HPKE_KEY_free(hpke);
        config
    };
    Ok((ctx.build(), config))
}

#[tokio::test]
async fn hard_ech_completes_an_accepted_handshake_and_http_request() -> Result<()> {
    let credentials = TlsCredentials::new()?;
    let (context, ech_config) = server(&credentials)?;
    let resolver = Resolver::with_ech_config(&credentials, ech_config).await?;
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
            socket.set_read_timeout(Some(Duration::from_secs(5)))?;
            socket.set_write_timeout(Some(Duration::from_secs(5)))?;
            let mut stream = Ssl::new(&context)?.accept(socket)?;
            // SAFETY: the connected stream owns this SSL for the entire call.
            assert_eq!(unsafe { ffi::SSL_ech_accepted(stream.ssl().as_ptr()) }, 1);
            assert_eq!(
                stream.ssl().servername(NameType::HOST_NAME),
                Some("ech.invalid")
            );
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
    let fetch = Transport::Raw.fetch(&client, Request::get(&url)?);
    tokio::try_join!(origin, fetch)?;
    assert!(client.shutdown().is_clean());
    Ok(())
}
