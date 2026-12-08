use std::{fmt, path::PathBuf};

use anyhow::{Context, Result};
use curl::easy::{Easy2, Handler};

#[cfg(target_env = "ohos")]
const OHOS_SYSTEM_CA_PATH: &str = "/etc/security/certificates";

/// Owned TLS settings shared by HTTP and WebSocket connections.
#[derive(Clone, PartialEq, Eq)]
pub struct CurlTlsConfig {
    /// Verify both the server certificate chain and hostname.
    pub verify: bool,
    pub ca_cert: Option<PathBuf>,
    pub client_cert: Option<PathBuf>,
    pub client_key: Option<PathBuf>,
    pub client_cert_password: Option<String>,
}

impl Default for CurlTlsConfig {
    fn default() -> Self {
        Self {
            verify: true,
            ca_cert: None,
            client_cert: None,
            client_key: None,
            client_cert_password: None,
        }
    }
}

impl fmt::Debug for CurlTlsConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CurlTlsConfig")
            .field("verify", &self.verify)
            .field("ca_cert", &self.ca_cert)
            .field("client_cert", &self.client_cert)
            .field("client_key", &self.client_key)
            .field(
                "client_cert_password",
                &self.client_cert_password.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

impl CurlTlsConfig {
    /// Install TLS settings on a fresh handle, before its first transfer.
    ///
    /// The caller decides whether credentials are allowed for the current URL.
    /// CA trust applies even when the client identity is omitted. Using a fresh
    /// handle lets curl isolate reusable connections by their TLS settings.
    pub fn configure<H: Handler>(
        &self,
        easy: &mut Easy2<H>,
        include_client_identity: bool,
    ) -> Result<()> {
        easy.ssl_verify_peer(self.verify)
            .context("failed to configure curl TLS peer verification")?;
        easy.ssl_verify_host(self.verify)
            .context("failed to configure curl TLS host verification")?;
        if let Some(ca_cert) = &self.ca_cert {
            #[cfg(windows)]
            let configured = easy.ssl_cainfo_blob(&read_ca_cert(ca_cert)?);
            #[cfg(not(windows))]
            let configured = easy.cainfo(ca_cert);
            configured.with_context(|| {
                format!(
                    "failed to configure curl CA certificate `{}`",
                    ca_cert.display()
                )
            })?;
        }
        #[cfg(target_env = "ohos")]
        if self.ca_cert.is_none()
            && std::env::var_os("SSL_CERT_FILE").is_none()
            && std::env::var_os("SSL_CERT_DIR").is_none()
        {
            easy.capath(OHOS_SYSTEM_CA_PATH)
                .context("configure HarmonyOS system CA certificates")?;
        }
        #[cfg(any(target_os = "macos", target_env = "ohos"))]
        if self.ca_cert.is_some() {
            // An explicit CA file overrides SSL_CERT_DIR as well as
            // SSL_CERT_FILE, which curl-rust applies to a fresh handle.
            clear_ca_directory(easy, curl_sys::CURLOPT_CAPATH)?;
        }
        if include_client_identity {
            if let Some(client_cert) = &self.client_cert {
                easy.ssl_cert(client_cert).with_context(|| {
                    format!(
                        "failed to configure curl client certificate `{}`",
                        client_cert.display()
                    )
                })?;
                let cert_type = match client_cert
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .map(str::to_ascii_lowercase)
                    .as_deref()
                {
                    Some("p12" | "pfx") => "P12",
                    Some("cer" | "der") => "DER",
                    _ => "PEM",
                };
                easy.ssl_cert_type(cert_type)
                    .context("failed to configure curl client certificate type")?;
            }
            if let Some(client_key) = &self.client_key {
                easy.ssl_key(client_key).with_context(|| {
                    format!(
                        "failed to configure curl client private key `{}`",
                        client_key.display()
                    )
                })?;
                easy.ssl_key_type("PEM")
                    .context("failed to configure curl client private key type")?;
            }
            if let Some(password) = &self.client_cert_password {
                easy.key_password(password)
                    .context("failed to configure curl client certificate password")?;
            }
        }
        Ok(())
    }

    /// Install certificate-chain and hostname verification for an HTTPS proxy.
    ///
    /// libcurl keeps proxy TLS settings separate from origin TLS settings. The
    /// configured CA is shared, but client identities remain origin-only unless
    /// a dedicated proxy identity is added in the future.
    pub fn configure_https_proxy<H: Handler>(&self, easy: &mut Easy2<H>) -> Result<()> {
        easy.proxy_ssl_verify_peer(self.verify)
            .context("failed to configure curl HTTPS proxy peer verification")?;
        easy.proxy_ssl_verify_host(self.verify)
            .context("failed to configure curl HTTPS proxy host verification")?;
        if let Some(ca_cert) = &self.ca_cert {
            #[cfg(windows)]
            let configured = easy.proxy_ssl_cainfo_blob(&read_ca_cert(ca_cert)?);
            #[cfg(not(windows))]
            let configured = easy.proxy_cainfo(ca_cert.to_str().with_context(|| {
                format!(
                    "curl HTTPS proxy CA certificate path is not valid UTF-8: `{}`",
                    ca_cert.display()
                )
            })?);
            configured.with_context(|| {
                format!(
                    "failed to configure curl HTTPS proxy CA certificate `{}`",
                    ca_cert.display()
                )
            })?;
        }
        #[cfg(any(target_os = "macos", target_env = "ohos"))]
        if self.ca_cert.is_some() {
            clear_ca_directory(easy, curl_sys::CURLOPT_PROXY_CAPATH)?;
        } else if self.verify {
            // curl-rust applies explicit certificate environment variables
            // to the origin. Share the same trust sources with HTTPS proxies.
            let file = std::env::var_os("SSL_CERT_FILE");
            let directory = std::env::var_os("SSL_CERT_DIR");
            if let Some(file) = &file {
                easy.proxy_cainfo(file.to_str().context("SSL_CERT_FILE is not valid UTF-8")?)
                    .context("failed to configure HTTPS proxy SSL_CERT_FILE")?;
            }
            if let Some(directory) = &directory {
                easy.proxy_capath(std::path::Path::new(directory))
                    .context("failed to configure HTTPS proxy SSL_CERT_DIR")?;
            }
            #[cfg(target_env = "ohos")]
            if file.is_none() && directory.is_none() {
                easy.proxy_capath(OHOS_SYSTEM_CA_PATH)
                    .context("configure HarmonyOS system CA certificates for the proxy")?;
            }
        }
        Ok(())
    }
}

/// The CA file's contents, handed to curl as a blob on Windows. Schannel opens a
/// CA file path in the ANSI code page, so a path with any character outside it
/// fails with curl error 77 even though the file exists (#2473).
#[cfg(windows)]
fn read_ca_cert(ca_cert: &std::path::Path) -> Result<Vec<u8>> {
    std::fs::read(ca_cert)
        .with_context(|| format!("failed to read CA certificate `{}`", ca_cert.display()))
}

#[cfg(any(target_os = "macos", target_env = "ohos"))]
fn clear_ca_directory<H: Handler>(easy: &mut Easy2<H>, option: curl_sys::CURLoption) -> Result<()> {
    // SAFETY: the caller supplies a CA directory string option, `easy` is
    // exclusively borrowed, and libcurl accepts NULL to clear this setting.
    let result = unsafe {
        curl_sys::curl_easy_setopt(easy.raw(), option, std::ptr::null::<std::ffi::c_char>())
    };
    if result != curl_sys::CURLE_OK {
        return Err(curl::Error::new(result)).context("failed to clear curl CA directory override");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_omits_client_certificate_password() {
        let config = CurlTlsConfig {
            client_cert_password: Some("private-certificate-password".to_owned()),
            ..CurlTlsConfig::default()
        };
        let debug = format!("{config:?}");
        assert!(!debug.contains("private-certificate-password"));
        assert!(debug.contains("[REDACTED]"));
    }

    /// A CA file whose path holds non-ASCII characters is trusted like any
    /// other (#2473).
    #[test]
    fn ca_cert_at_non_ascii_path_is_trusted() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
            sync::Arc,
        };

        use curl::easy::WriteError;
        use rustls::{
            ServerConfig, ServerConnection, StreamOwned,
            pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
        };

        struct Body(Vec<u8>);
        impl Handler for Body {
            fn write(&mut self, data: &[u8]) -> Result<usize, WriteError> {
                self.0.extend_from_slice(data);
                Ok(data.len())
            }
        }

        let certificate = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let ca_cert = directory.path().join("中文目录 é 🔒").join("证书.pem");
        std::fs::create_dir_all(ca_cert.parent().unwrap()).unwrap();
        std::fs::write(&ca_cert, certificate.cert.pem()).unwrap();

        let server_config = Arc::new(
            ServerConfig::builder()
                .with_no_client_auth()
                .with_single_cert(
                    vec![CertificateDer::from(certificate.cert.der().to_vec())],
                    PrivateKeyDer::from(PrivatePkcs8KeyDer::from(
                        certificate.key_pair.serialize_der(),
                    )),
                )
                .unwrap(),
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut tls = StreamOwned::new(ServerConnection::new(server_config).unwrap(), stream);
            let mut request = Vec::new();
            let mut buffer = [0; 1024];
            while !request.ends_with(b"\r\n\r\n") {
                let read = tls.read(&mut buffer).unwrap();
                assert_ne!(read, 0, "client closed before sending a request");
                request.extend_from_slice(&buffer[..read]);
            }
            tls.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .unwrap();
            tls.conn.send_close_notify();
            tls.flush().unwrap();
        });

        let config = CurlTlsConfig {
            ca_cert: Some(ca_cert),
            ..CurlTlsConfig::default()
        };
        let mut easy = Easy2::new(Body(Vec::new()));
        easy.url(&format!("https://localhost:{port}/")).unwrap();
        let mut resolve = curl::easy::List::new();
        resolve
            .append(&format!("localhost:{port}:127.0.0.1"))
            .unwrap();
        easy.resolve(resolve).unwrap();
        config.configure(&mut easy, false).unwrap();
        easy.perform().unwrap();
        assert_eq!(easy.response_code().unwrap(), 200);
        assert_eq!(easy.get_ref().0, b"ok");
        server.join().unwrap();
    }
}
